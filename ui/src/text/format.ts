// Every displayed value goes through here. It wraps the browser's Intl
// functions: numbers and dates as the person's region writes them, words
// (durations, "3 minutes ago", lists) in the UI language, times in the home's
// time zone and on the person's clock, temperatures in the person's unit.
// What a person chose of it (Settings › Language and region) stands in
// `formatPrefs`; what they did not is the browser's region's, and the home's
// unit. Formatter objects are cached.
import { signal, type Signal } from '@preact/signals';
import type { Region } from '../api/types';
import { lang, languages } from './t';

export interface FormatPrefs {
  /** IANA zone of the home; empty = the browser's. */
  timeZone: string;
  /** The person's own, else the home's. */
  temperature: 'celsius' | 'fahrenheit';
  /** The country the person has dates and numbers written as in ("AT"); the browser's region without one. */
  country?: string;
  /** The person's clock; the region's without one. */
  clock?: Region['clock'];
  /** The first day of the person's week; the region's without one. */
  firstDay?: Region['first_day'];
  /** The home's currency (ISO 4217); none while it is not known. */
  currency?: string;
}

export const formatPrefs = signal<FormatPrefs>({ timeZone: '', temperature: 'celsius' });

/** Unit symbols and conversions from the catalogue (contracts/units.yaml). */
export interface UnitInfo {
  symbol: string;
  quantity: string;
  factor: number;
  offset: number;
}
export const unitTable = signal<Record<string, UnitInfo>>({});

const cache = new Map<string, unknown>();
let cacheKey = '';

/** The script we write a language in, whichever its browser would: Serbian in Latin letters, Chinese in the simplified ones. */
const SCRIPT: Record<string, string> = { sr: 'Latn', zh: 'Hans' };
let browserTag = '';
let browserIs = '';
/** The browser's locale, in the script we write its language in and with the years everything here counts by. */
function browserLocale(): string {
  const tag = (typeof navigator !== 'undefined' && navigator.language) || 'en';
  if (tag !== browserTag) {
    browserTag = tag;
    browserIs = tag;
    try {
      const script = SCRIPT[new Intl.Locale(tag).language];
      browserIs = gregorian(script ? new Intl.Locale(tag, { script }).toString() : tag);
    } catch {
      /* a tag Intl does not take: as it is */
    }
  }
  return browserIs;
}

/** A locale with the years everything here counts by: Thailand's own calendar is 543 ahead. */
function gregorian(locale: string): string {
  const l = new Intl.Locale(locale);
  return l.language === 'th' || l.maximize().region === 'TH' ? new Intl.Locale(locale, { calendar: 'gregory' }).toString() : locale;
}

/** A locale on a clock of 24 hours or of twice 12. */
const onClock = (locale: string, clock: Region['clock']) => (clock ? new Intl.Locale(locale, { hourCycle: clock === 'h12' ? 'h12' : 'h23' }).toString() : locale);

const made = new Map<string, string>();
/** One of the locales below, made once for each language and choice; `or` where Intl does not take a tag. */
function tagOf(key: string, or: string, make: () => string): string {
  let l = made.get(key);
  if (!l) {
    l = or;
    try {
      l = make();
    } catch {
      /* a tag Intl does not take */
    }
    made.set(key, l);
  }
  return l;
}

/**
 * The browser's region as a reader of `l` has it. American English is what many computers say without having been
 * asked, and a browser may name no region: neither says where someone is who reads another language here, so it is
 * that language's own region then.
 */
function browserRule(l: string): string {
  const browser = browserLocale();
  return tagOf(`b ${browser} ${l}`, browser, () => {
    const b = new Intl.Locale(browser);
    return l !== 'en' && (!b.region || (b.language === 'en' && b.region === 'US')) ? gregorian(`${l}-${new Intl.Locale(l).maximize().region}`) : browser;
  });
}

/**
 * How a country writes numbers, dates and the clock for a reader of `l`: that language in that country where there is
 * such a way (`de-AT`), else the country's own (`en-US` for a reader of German). The core writes by the same rule
 * (crates/homesm-words/src/regions.rs).
 */
export function regionLocale(l: string, country: string): string {
  return tagOf(`r ${l} ${country}`, l, () => {
    const tag = `${l}-${country}`;
    const known = new Intl.Locale(new Intl.DateTimeFormat(tag).resolvedOptions().locale);
    const theirs = new Intl.Locale(`und-${country}`).maximize().language;
    const is = known.region === country && known.language === new Intl.Locale(l).language ? tag : [theirs, SCRIPT[theirs], country].filter(Boolean).join('-');
    return new Intl.Locale(is, { calendar: 'gregory', numberingSystem: 'latn' }).toString();
  });
}

/** The region the person chose, else the browser's, on its own clock. */
const plainLocale = (l = lang.value, { country } = formatPrefs.value) => (country ? regionLocale(l, country) : browserRule(l));
/** The clock of that region. */
export const regionClock = () => (new Intl.DateTimeFormat(plainLocale(), { timeStyle: 'short' }).resolvedOptions().hour12 ? 'h12' : 'h24');

/** Locale for numbers, dates and the clock: the region the person chose, else the browser's; on the person's clock. */
export function formatLocale(): string {
  const { clock } = formatPrefs.value;
  const is = plainLocale();
  return clock ? tagOf(`c ${clock} ${is}`, is, () => onClock(is, clock)) : is;
}

const regionOf = (tag: string) => {
  try {
    return new Intl.Locale(tag).maximize().region;
  } catch {
    return undefined;
  }
};
/** The region numbers, dates and the clock are written as in ("AT"): the person's own, else the browser's; none where the browser cannot say. */
export const region = () => formatPrefs.value.country ?? browserRegion();
/** The region of the browser, for a person who chose none. */
export const browserRegion = () => regionOf(browserRule(lang.value));

/** Locale for words inside values: the UI language with that region, on the person's clock. */
export function textLocale(): string {
  const l = lang.value;
  const country = region();
  const clock = formatPrefs.value.clock;
  return country ? tagOf(`t ${clock} ${l}-${country}`, l, () => onClock(gregorian(`${l}-${country}`), clock)) : l;
}

/**
 * Locale for the time, and for a date that names its month or its day: that of {@link formatLocale}, but the UI
 * language's own words where the person chose a country that writes in another language ("30 déc. 2026" and "9:05 PM"
 * for a reader of French with the United States), on that country's clock.
 */
export function dateLocale(): string {
  const is = formatLocale();
  if (!formatPrefs.value.country || new Intl.Locale(is).language === new Intl.Locale(lang.value).language) return is;
  const text = textLocale();
  return tagOf(`d ${is} ${text}`, text, () => onClock(text, formatPrefs.value.clock ?? regionClock()));
}

function cached<T>(kind: string, locale: string, opts: object, make: () => T): T {
  const p = formatPrefs.value;
  const k = [p.timeZone, lang.value, p.country, p.clock].join('|');
  if (k !== cacheKey) {
    cache.clear();
    cacheKey = k;
  }
  const key = kind + locale + JSON.stringify(opts);
  let f = cache.get(key) as T | undefined;
  if (!f) {
    f = make();
    cache.set(key, f);
  }
  return f;
}

/** What writes numbers so; one that rounds to zero has no minus ("0 °C", never "-0 °C"). */
function nf(opts: Intl.NumberFormatOptions, locale = formatLocale()) {
  return cached('n', locale, opts, () => {
    const f = new Intl.NumberFormat(locale, opts);
    const none = f.format(-0);
    return {
      format(v: number) {
        const s = f.format(v);
        return s === none ? f.format(0) : s;
      },
    };
  });
}

export const DASH = '–';

/** A plain number with at most `digits` decimals. */
export function num(value: number | null | undefined, digits = 0, minDigits = 0): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return DASH;
  return nf({ maximumFractionDigits: digits, minimumFractionDigits: Math.min(minDigits, digits) }).format(value);
}

/** A percentage given as 0–100. */
export function percent(value: number | null | undefined, digits = 0): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return DASH;
  return nf({ style: 'percent', maximumFractionDigits: digits }).format(value / 100);
}

const INTL_UNITS: Record<string, string> = {
  celsius: 'celsius',
  fahrenheit: 'fahrenheit',
  millisecond: 'millisecond',
  second: 'second',
  minute: 'minute',
  hour: 'hour',
  bit_per_second: 'bit-per-second',
  kilobit_per_second: 'kilobit-per-second',
  megabit_per_second: 'megabit-per-second',
  gigabit_per_second: 'gigabit-per-second',
  metre: 'meter',
  kilometre: 'kilometer',
  mile: 'mile',
  foot: 'foot',
};

/** Data rates in the largest unit that keeps them at 1 or more. */
const RATES: [number, string][] = [
  [1e9, 'gigabit_per_second'],
  [1e6, 'megabit_per_second'],
  [1e3, 'kilobit_per_second'],
];

/** The unit a value is shown in: the person's temperature unit, kWh and kW for energy and power from 1,000 Wh and 1,000 W. */
export function displayUnit(unit: string, value?: number): string {
  if (unit === 'celsius' || unit === 'fahrenheit') return formatPrefs.value.temperature;
  if (value !== undefined && Math.abs(value) >= 1000) {
    if (unit === 'watt_hour') return 'kilowatt_hour';
    if (unit === 'watt') return 'kilowatt';
  }
  if (unit === 'bit_per_second' && value !== undefined) return RATES.find(([min]) => Math.abs(value) >= min)?.[1] ?? unit;
  // A time measured in seconds: a latency in milliseconds, a UPS's runtime in minutes or hours.
  if (unit === 'second' && value !== undefined) {
    const a = Math.abs(value);
    if (a > 0 && a < 1) return 'millisecond';
    if (a >= 7200) return 'hour';
    if (a >= 120) return 'minute';
  }
  // A car's range and odometer are read in kilometres.
  if (unit === 'metre' && value !== undefined && Math.abs(value) >= 10000) return 'kilometre';
  // An electricity price is read in hundredths of its currency (cents, centimes, pence): 28.67 c/kWh.
  if (unit === 'money_per_kilowatt_hour') return 'hundredth_per_kilowatt_hour';
  // A car's range in kilometres, a water meter in cubic metres.
  if (value !== undefined && Math.abs(value) >= 1000) {
    if (unit === 'metre') return 'kilometre';
    if (unit === 'litre') return 'cubic_metre';
  }
  return unit;
}

/** Converts between two units of one quantity. */
export function convert(value: number, from: string, to: string): number {
  if (from === to) return value;
  const u = unitTable.value;
  const a = u[from];
  const b = u[to];
  if (!a || !b || a.quantity !== b.quantity) return value;
  const stored = value * a.factor + a.offset;
  return (stored - b.offset) / b.factor;
}

export function unitSymbol(unit: string): string {
  if (unit === 'percent') return '%';
  // A hundredth of a pound is a penny; the table's "c" is right for cents and centimes.
  if (unit === 'hundredth_per_kilowatt_hour' && formatPrefs.value.currency === 'GBP') return 'p/kWh';
  return unitTable.value[unit]?.symbol ?? unit;
}

/** The decimals a number has, up to 6: 1.999 has 3. */
function decimalsOf(v: number): number {
  for (let d = 0; d < 6; d++) if (Math.abs(v - Number(v.toFixed(d))) < 1e-9 * Math.max(1, Math.abs(v))) return d;
  return 6;
}

/**
 * Whether `shown` writes a number of `unit` with its digits as they are, the decimal point moved: the same unit, or one a
 * power of ten from it with no offset (W in kW, a price in hundredths, bit/s in Mbit/s, seconds in milliseconds).
 */
function sameDigits(unit: string, shown: string): boolean {
  if (shown === unit) return true;
  if (convert(0, unit, shown) !== 0) return false;
  const k = Math.log10(Math.abs(convert(1, unit, shown)));
  return Number.isFinite(k) && Math.abs(k - Math.round(k)) < 1e-9;
}

/**
 * A measured number with its unit, converted to the person's unit, e.g. "21.5 °C", "60 %", "2,700 K". With `exact`
 * (a number a person typed, a value a rule compared), never rounded in a unit that only moves its decimal point: a
 * rule's 1,999 W reads "1.999 kW" and its 0.08125 /kWh "8.125 c/kWh", as it holds. Converted to a unit that changes its
 * digits it reads as a measured number of that unit does: 70 °F in a °C home is "21.11 °C".
 */
export function quantity(value: number | null | undefined, unit: string | undefined, digits = 1, exact = false): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return DASH;
  if (!unit) return num(value, digits);
  if (unit === 'byte') return bytes(value);
  // A time of a minute or more reads as a duration: "2 hr, 15 min".
  if (unitTable.value[unit]?.quantity === 'time' && Math.abs(convert(value, unit, 'second')) >= 60) return duration(Math.abs(convert(value, unit, 'second')));
  const shown = displayUnit(unit, value);
  const v = convert(value, unit, shown);
  // Energy and power in kWh and kW: two decimals below 10, one from 10 ("6.64 kWh", "12.3 kWh"), a trailing zero dropped.
  const d =
    shown === 'kilowatt_hour' || shown === 'kilowatt'
      ? Math.abs(v) < 10 ? 2 : 1
      : shown === 'hundredth_per_kilowatt_hour'
        ? 2
        : shown !== unit && shown.endsWith('bit_per_second')
          ? 1
          : shown === 'millisecond'
            ? Math.abs(v) < 10 ? 1 : 0
            : shown === 'minute' && unit === 'second'
              ? 0
              : shown === 'hour' && unit === 'second'
                ? 1
                : digits;
  const dd = exact && sameDigits(unit, shown) ? Math.max(d, decimalsOf(v)) : d;
  if (shown === 'percent') return percent(v, dd);
  if (unitTable.value[shown]?.symbol === '') return num(v, dd);
  const intl = INTL_UNITS[shown];
  if (intl) return nf({ style: 'unit', unit: intl, unitDisplay: 'short', maximumFractionDigits: dd }).format(v);
  return `${num(v, dd)} ${unitSymbol(shown)}`;
}

/** Durations: the two largest units, e.g. "1 hr, 30 min". */
export function duration(seconds: number | null | undefined, style: 'long' | 'short' | 'narrow' = 'short', parts = 2): string {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds) || seconds < 0) return DASH;
  const units: [string, number][] = [
    ['day', 86400],
    ['hour', 3600],
    ['minute', 60],
    ['second', 1],
  ];
  const locale = textLocale();
  const one = (n: number, unit: string) => nf({ style: 'unit', unit, unitDisplay: style, maximumFractionDigits: 1 }, locale).format(n);
  if (seconds > 0 && seconds < 1) return one(Math.round(seconds * 10) / 10, 'second');
  const out: string[] = [];
  let rest = Math.round(seconds);
  for (const [unit, size] of units) {
    const n = Math.floor(rest / size);
    rest -= n * size;
    if (n > 0) out.push(one(n, unit));
    else if (out.length) break;
    if (out.length >= parts) break;
  }
  if (!out.length) out.push(one(0, 'second'));
  return list(out, 'unit');
}

const ISO = /^(-)?P(?:(\d+)D)?(?:T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+(?:\.\d+)?)S)?)?$/;

/** Seconds in an ISO 8601 duration such as PT5M; NaN when it is not one. */
export function isoSeconds(iso: string | null | undefined): number {
  const m = iso ? ISO.exec(iso) : null;
  if (!m) return NaN;
  const s = (Number(m[2] ?? 0) * 86400 + Number(m[3] ?? 0) * 3600 + Number(m[4] ?? 0) * 60 + Number(m[5] ?? 0)) * (m[1] ? -1 : 1);
  return s;
}

/** An ISO 8601 duration for a number of seconds (negative gives "-PT..."). */
export function isoDuration(seconds: number): string {
  const neg = seconds < 0;
  let s = Math.abs(seconds);
  const d = Math.floor(s / 86400);
  s -= d * 86400;
  const h = Math.floor(s / 3600);
  s -= h * 3600;
  const m = Math.floor(s / 60);
  s = Math.round((s - m * 60) * 1000) / 1000;
  let out = 'P';
  if (d) out += `${d}D`;
  if (h || m || s || !d) {
    out += 'T';
    if (h) out += `${h}H`;
    if (m) out += `${m}M`;
    if (s || (!h && !m)) out += `${s}S`;
  }
  return (neg ? '-' : '') + out;
}

/** An ISO duration for people: "5 min". */
export function isoText(iso: string | null | undefined, style: 'long' | 'short' = 'short'): string {
  const s = isoSeconds(iso);
  return Number.isNaN(s) ? DASH : duration(Math.abs(s), style, 3);
}

function dtf(opts: Intl.DateTimeFormatOptions) {
  const tz = formatPrefs.value.timeZone || undefined;
  const o: Intl.DateTimeFormatOptions = { ...opts, timeZone: tz };
  const locale = opts.dateStyle === 'short' ? formatLocale() : dateLocale();
  return cached('d', locale, o, () => {
    try {
      return new Intl.DateTimeFormat(locale, o);
    } catch {
      return new Intl.DateTimeFormat(locale, { ...o, timeZone: undefined });
    }
  });
}

type When = string | number | Date | null | undefined;
function toDate(v: When): Date | undefined {
  if (v === null || v === undefined || v === '') return undefined;
  const d = v instanceof Date ? v : new Date(v);
  return Number.isNaN(d.getTime()) ? undefined : d;
}

export function date(v: When, style: 'short' | 'medium' | 'long' = 'medium'): string {
  const d = toDate(v);
  return d ? dtf({ dateStyle: style }).format(d) : DASH;
}

export function time(v: When, seconds = false): string {
  const d = toDate(v);
  return d ? dtf({ timeStyle: seconds ? 'medium' : 'short' }).format(d) : DASH;
}

/** A whole hour, as short as people there write it: "21:00", and "9 PM" where a day has twice twelve. */
export function hour(v: When): string {
  const d = toDate(v);
  if (!d) return DASH;
  const f = dtf({ hour: 'numeric' });
  return f.resolvedOptions().hour12 && !Number(dtf({ minute: 'numeric' }).format(d)) ? f.format(d) : time(d);
}

export function dateTime(v: When): string {
  const d = toDate(v);
  return d ? dtf({ dateStyle: 'medium', timeStyle: 'short' }).format(d) : DASH;
}

/** A time of day such as "22:30" for people: "10:30 PM" where the region says so. */
export function timeOfDay(hhmm: string | null | undefined): string {
  if (!hhmm) return DASH;
  const [h, m] = hhmm.split(':').map(Number);
  if (h === undefined || m === undefined || Number.isNaN(h) || Number.isNaN(m)) return hhmm;
  const d = new Date(Date.UTC(2000, 0, 1, h, m));
  return cached('tod', dateLocale(), {}, () => new Intl.DateTimeFormat(dateLocale(), { hour: 'numeric', minute: '2-digit', timeZone: 'UTC' })).format(d);
}

let passing: ReturnType<typeof setInterval> | undefined;
/** Moves on every half minute, by a timer that runs only while something drawn reads it. */
const halfMinutes: Signal<number> = signal(0, {
  watched() {
    passing = setInterval(() => halfMinutes.value++, 30_000);
  },
  unwatched() {
    clearInterval(passing);
  },
});
/** The time now, for a text or a list counted from it: what is drawn with it is drawn again by itself as time passes ("3 minutes ago"). */
export function timeNow(): number {
  void halfMinutes.value;
  return Date.now();
}

/** "today, 10:42", or the date and time when it is not today. */
export function when(v: When): string {
  const d = toDate(v);
  if (!d) return DASH;
  const today = date(new Date(timeNow()));
  return date(d) === today ? time(d) : dateTime(d);
}

/** "3 minutes ago", "in 2 hours", "yesterday". */
export function relative(v: When, now = timeNow()): string {
  const d = toDate(v);
  if (!d) return DASH;
  const diff = (d.getTime() - now) / 1000;
  const abs = Math.abs(diff);
  const locale = textLocale();
  const rtf = cached('r', locale, {}, () => new Intl.RelativeTimeFormat(locale, { numeric: 'auto', style: 'long' }));
  if (abs < 45) return rtf.format(0, 'second');
  if (abs < 3600) return rtf.format(Math.round(diff / 60), 'minute');
  if (abs < 86400) return rtf.format(Math.round(diff / 3600), 'hour');
  if (abs < 86400 * 7) return rtf.format(Math.round(diff / 86400), 'day');
  return date(d);
}

/** A day counted from today in words: "today", "tomorrow", "3 days ago". */
export function relativeDays(n: number): string {
  const locale = textLocale();
  return cached('r', locale, {}, () => new Intl.RelativeTimeFormat(locale, { numeric: 'auto', style: 'long' })).format(n, 'day');
}

/** "a, b and c" (conjunction), "a, b or c" (disjunction) or "a, b" (unit list). */
export function list(items: string[], type: 'conjunction' | 'disjunction' | 'unit' = 'conjunction'): string {
  const locale = textLocale();
  const f = cached('l', locale, { type }, () => new Intl.ListFormat(locale, { type, style: type === 'unit' ? 'narrow' : 'long' }));
  return f.format(items);
}

/** A weekday's short name in the UI language, 0 = Monday. */
export function weekday(i: number, style: 'short' | 'long' = 'short'): string {
  const d = new Date(Date.UTC(2024, 0, 1 + i)); // 1 January 2024 was a Monday
  return cached('wd', textLocale(), { style }, () => new Intl.DateTimeFormat(textLocale(), { weekday: style, timeZone: 'UTC' })).format(d);
}

/** A language's own name: "Deutsch", "Українська". */
export function nativeLanguageName(code: string): string {
  try {
    const n = new Intl.DisplayNames([code], { type: 'language' }).of(code) ?? code;
    return n.charAt(0).toLocaleUpperCase(code) + n.slice(1);
  } catch {
    return code;
  }
}

/** The languages to choose from, by their own names: English first, the others in the order of a dictionary, one script after the other. */
export function languageChoices(): { value: string; label: string }[] {
  const { compare } = new Intl.Collator('en');
  return languages.map((l) => ({ value: l, label: nativeLanguageName(l) })).sort((a, b) => Number(b.value === 'en') - Number(a.value === 'en') || compare(a.label, b.label));
}

/** Midnight of a day in a time zone (the home's when left out), as milliseconds. */
export function midnight(at: number, tz = formatPrefs.value.timeZone): number {
  const parts = Object.fromEntries(
    new Intl.DateTimeFormat('en-US', { timeZone: tz || undefined, year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', second: 'numeric', hourCycle: 'h23' })
      .formatToParts(new Date(at))
      .map((p) => [p.type, Number(p.value)]),
  ) as Record<string, number>;
  const wall = Date.UTC(parts.year!, parts.month! - 1, parts.day!, parts.hour!, parts.minute!, parts.second!);
  const offset = wall - Math.floor(at / 1000) * 1000;
  return Date.UTC(parts.year!, parts.month! - 1, parts.day!) - offset;
}

/** The browser's own time zone. */
export function browserTimeZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone;
}

/** Every time zone the browser knows. */
export function timeZones(): string[] {
  try {
    return Intl.supportedValuesOf('timeZone');
  } catch {
    return [browserTimeZone()];
  }
}

/** Sorts strings the way the UI language does. */
export function compare(a: string, b: string): number {
  const locale = lang.value;
  return cached('c', locale, {}, () => new Intl.Collator(locale, { sensitivity: 'base', numeric: true })).compare(a, b);
}

/** An amount of money in its currency (ISO 4217), e.g. "DKK 12.30", with `digits` decimals (the currency's own when left out). */
export function money(amount: number, currency: string, digits?: number): string {
  try {
    return nf({ style: 'currency', currency, minimumFractionDigits: digits, maximumFractionDigits: digits }).format(amount);
  } catch {
    return `${num(amount, digits ?? 2)} ${currency}`;
  }
}

/** Every currency the browser knows. */
export function currencies(): string[] {
  try {
    return Intl.supportedValuesOf('currency');
  } catch {
    return ['EUR', 'USD', 'GBP', 'JPY', 'CNY', 'INR', 'BRL', 'CAD', 'AUD', 'PLN', 'SEK', 'DKK'];
  }
}

/** A data size in bytes (SI units). */
export function bytes(value: number | null | undefined): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return DASH;
  const units = ['byte', 'kilobyte', 'megabyte', 'gigabyte', 'terabyte'];
  let i = 0;
  let v = Math.abs(value);
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  return nf({ style: 'unit', unit: units[i], unitDisplay: 'short', maximumFractionDigits: v < 10 && i > 0 ? 1 : 0 }).format(v);
}

/** The name of the day an instant is in, in the home's time zone and the UI language: "Tuesday". */
export function dayName(v: When, style: 'long' | 'short' = 'long'): string {
  const d = toDate(v);
  if (!d) return DASH;
  const tz = formatPrefs.value.timeZone || undefined;
  return cached('dn', textLocale(), { style, tz }, () => new Intl.DateTimeFormat(textLocale(), { weekday: style, timeZone: tz })).format(d);
}

/** A day as a clock shows it, in the UI language and the home's time zone: "Tuesday 11 November", or short "Tue 11 Nov"; with `year`, "Tuesday 11 November 2025". */
export function clockDate(v: When, style: 'long' | 'short' = 'long', year = false): string {
  const d = toDate(v);
  if (!d) return DASH;
  const tz = formatPrefs.value.timeZone || undefined;
  const o: Intl.DateTimeFormatOptions = style === 'long' ? { weekday: 'long', day: 'numeric', month: 'long' } : { weekday: 'short', day: 'numeric', month: 'short' };
  if (year) o.year = 'numeric';
  return cached('cl', textLocale(), { ...o, tz }, () => new Intl.DateTimeFormat(textLocale(), { ...o, timeZone: tz })).format(d);
}

/** A short duration given in milliseconds, as a request's time: "38 ms", "4.5 s", then as {@link duration}. */
export function millis(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) return DASH;
  const one = (n: number, unit: string, digits: number) => nf({ style: 'unit', unit, unitDisplay: 'short', maximumFractionDigits: digits }, textLocale()).format(n);
  if (ms < 1000) return one(Math.round(ms), 'millisecond', 0);
  if (ms < 60_000) return one(ms / 1000, 'second', 1);
  return duration(ms / 1000);
}

/** A calendar day written as 2026-11-13, as the region writes it: "13 Nov 2026". */
export function calendarDay(isoDay: string | null | undefined): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(isoDay ?? '');
  if (!m) return isoDay || DASH;
  const d = new Date(Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])));
  return cached('cd', dateLocale(), {}, () => new Intl.DateTimeFormat(dateLocale(), { dateStyle: 'medium', timeZone: 'UTC' })).format(d);
}

/** A moment for "since …": its time when it is today, the weekday and time within the last six days, else the date. */
export function sinceWhen(v: When, now = timeNow()): string {
  const d = toDate(v);
  if (!d) return DASH;
  if (date(d) === date(new Date(now))) return time(d);
  if (now - d.getTime() < 6 * 86400_000) return `${dayName(d)} ${time(d)}`;
  return date(d);
}

/** A calendar day ahead for people: its weekday within the coming six days ("Sunday"), else the date. */
export function dayAhead(isoDay: string | null | undefined, now = timeNow()): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(isoDay ?? '');
  if (!m) return isoDay || DASH;
  const noon = Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3]), 12);
  const days = (noon - now) / 86400_000;
  if (days > -1 && days < 6.5) return cached('wdu', textLocale(), {}, () => new Intl.DateTimeFormat(textLocale(), { weekday: 'long', timeZone: 'UTC' })).format(new Date(noon));
  return calendarDay(isoDay);
}

/** A calendar day in words where there are some: "today", "tomorrow", else as {@link dayAhead}. */
export function dayWord(isoDay: string, now = timeNow()): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(isoDay);
  if (!m) return isoDay || DASH;
  const tz = formatPrefs.value.timeZone || undefined;
  const [y, mo, d] = new Intl.DateTimeFormat('en-CA', { timeZone: tz, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date(now)).split('-').map(Number);
  const days = Math.round((Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])) - Date.UTC(y!, mo! - 1, d!)) / 86400_000);
  if (days === 0 || days === 1) return cached('rd', textLocale(), {}, () => new Intl.RelativeTimeFormat(textLocale(), { numeric: 'auto' })).format(days, 'day');
  return dayAhead(isoDay, now);
}
