// The weather at an event's place and time (`GET /calendar/forecast`,
// docs/contracts/api.md, "The weather at an event"), loaded with the chunks
// that show it: an event's sheet (its Weather row under Where), the agenda
// card (each item's picture and highest temperature) and the Kids view
// (what to take to an event away from home, and the day's own weather).
// It asks only for what it may: an event seen at `titles` or above, not
// ended, starting within 9 days. Answers are kept in memory for 30 minutes
// an item; an error is quiet, and the row is simply not there.
import { useEffect, useState } from 'preact/hooks';
import { request } from '../api/client';
import type { components } from '../api/schema';
import { convert, formatPrefs, num, quantity } from '../text/format';
import { optionName } from '../text/names';
import { t } from '../text/t';
import type { TimeItem } from './api';
import { addDays, startOf } from './time';

export type EventForecast = components['schemas']['EventForecast'];

/** How far ahead an item's weather is asked: about as far as the forecast reaches. */
const AHEAD = 9 * 86_400_000;
/** How long an item's answer is kept. */
const KEEP = 30 * 60_000;
/** Items whose answers are kept, at most; the oldest go first. */
const MAX_KEPT = 200;

const kept = new Map<string, { at: number; f: EventForecast | null }>();
const asking = new Map<string, Promise<EventForecast | null>>();

const keyOf = (it: TimeItem) => `${it.calendar} ${it.occurrence}`;

/** Whether an item's weather may be asked: an event seen at `titles` or above, not cancelled, not ended, starting within 9 days. */
export function asks(it: TimeItem | null | undefined, now = Date.now()): it is TimeItem {
  if (!it || it.kind !== 'event' || it.detail === 'busy' || it.status === 'cancelled') return false;
  // An item of whole days from its first midnight to the one after its last, in the home's zone.
  const starts = it.all_day ? startOf(it.starts.slice(0, 10)) : Date.parse(it.starts);
  const ends = it.all_day ? startOf(addDays((it.ends || it.starts).slice(0, 10), 1)) : Date.parse(it.ends);
  return ends > now && starts < now + AHEAD;
}

/** An item's answer kept less than 30 minutes ago: the weather, null for none, undefined when not kept. */
function fresh(key: string, now = Date.now()): EventForecast | null | undefined {
  const k = kept.get(key);
  return k && now - k.at < KEEP ? k.f : undefined;
}

/** An item's weather, kept or asked once (a second asker waits for the same answer); null when there is none. */
export function forecastOf(it: TimeItem): Promise<EventForecast | null> {
  const key = keyOf(it);
  const had = fresh(key);
  if (had !== undefined) return Promise.resolve(had);
  const out = asking.get(key);
  if (out) return out;
  const q = new URLSearchParams({ calendar: it.calendar, event: it.event });
  if (it.occurrence !== it.event) q.set('occurrence', it.occurrence);
  const p = request<EventForecast>('GET', `/calendar/forecast?${q}`).then(
    (f) => (f && typeof f.condition === 'string' ? f : null),
    () => null,
  );
  asking.set(key, p);
  void p.then((f) => {
    asking.delete(key);
    kept.delete(key);
    kept.set(key, { at: Date.now(), f });
    if (kept.size > MAX_KEPT) kept.delete(kept.keys().next().value as string);
  });
  return p;
}

/** The weather of an item, when it may be asked and has one; null otherwise, and while it is asked. */
export function useForecast(it: TimeItem | null | undefined): EventForecast | null {
  const key = asks(it) ? keyOf(it) : '';
  const [got, setGot] = useState<{ key: string; f: EventForecast | null }>(() => ({ key, f: key ? (fresh(key) ?? null) : null }));
  useEffect(() => {
    if (!key || !it) return;
    let live = true;
    void forecastOf(it).then((f) => {
      if (live) setGot({ key, f });
    });
    return () => {
      live = false;
    };
  }, [key]);
  return key && got.key === key ? got.f : null;
}

/** A condition's picture; a clear sky in the dark is a moon. */
export function emojiOf(cond: string | undefined, daylight: unknown = true): string {
  const c = cond ?? '';
  if (/thunder/.test(c)) return '⛈️';
  if (/snow|sleet/.test(c)) return '❄️';
  if (/rain/.test(c)) return '🌧️';
  if (/fog/.test(c)) return '🌫️';
  if (c === 'clear' || c === 'mostly_clear') return daylight === false ? '🌙' : '☀️';
  return c === 'partly_cloudy' && daylight !== false ? '⛅' : '☁️';
}

/** What to take, from the weather and the temperatures (°C): rain or thunder an umbrella, snow or sleet warm boots, below 12° a jacket, above 26° water, else a nice day. */
export function hintOf(f: { condition?: string; temperature_min?: number; temperature_max?: number }): string {
  const c = f.condition ?? '';
  const low = f.temperature_min ?? f.temperature_max;
  const high = f.temperature_max ?? f.temperature_min;
  const k = /rain|thunder/.test(c) ? 'umbrella' : /snow|sleet/.test(c) ? 'boots' : low !== undefined && low < 12 ? 'jacket' : high !== undefined && high > 26 ? 'water' : 'nice';
  return t(`kids.weather_${k}` as 'kids.weather_nice');
}

/** A temperature given in °C, whole, in the home's unit, without the sign of its unit. */
const deg = (c: number) => num(Math.round(convert(c, 'celsius', formatPrefs.value.temperature)));

/** The temperatures: "9–12°", or "12°" when both are the same. */
export function tempsOf(f: EventForecast): string {
  const lo = f.temperature_min;
  const hi = f.temperature_max;
  if (lo === undefined || hi === undefined) return hi !== undefined || lo !== undefined ? `${deg((hi ?? lo)!)}°` : '';
  return deg(lo) === deg(hi) ? `${deg(hi)}°` : `${deg(lo)}–${deg(hi)}°`;
}

/** The weather in a line: "9–12° · 4 mm · take an umbrella"; the precipitation where there is some. */
export function weatherLine(f: EventForecast): string {
  const mm = f.precipitation ?? 0;
  return [tempsOf(f), mm >= 0.1 ? quantity(mm, 'millimetre', mm < 1 ? 1 : 0) : '', hintOf(f)].filter(Boolean).join(' · ');
}

/** The Weather row under an event's Where: its picture and line; "Weather at home" first where the place is the home's. Nothing outside the range. */
export function WeatherRow({ item }: { item: TimeItem }) {
  const f = useForecast(item);
  if (!f) return null;
  return (
    <p class="cluster small cal-weather" data-place={f.place}>
      <span aria-hidden="true">{emojiOf(f.condition, f.daylight)}</span>
      <span>
        {f.place === 'home' ? <b>{t('cal.weather_home')}: </b> : <span class="visually-hidden">{t('cal.weather')}: </span>}
        <span class="visually-hidden">{optionName(f.condition, 'weather')}, </span>
        {weatherLine(f)}
      </span>
    </p>
  );
}

/** An agenda row's end: the picture and the highest temperature; the picture alone where `short`. Nothing for an item it may not ask. */
export function WeatherMark({ it, short }: { it: TimeItem; short?: boolean }) {
  const f = useForecast(it);
  if (!f) return null;
  const hi = f.temperature_max ?? f.temperature_min;
  return (
    <span class="cal-card-weather num">
      <span aria-hidden="true">{emojiOf(f.condition, f.daylight)}</span>
      <span class="visually-hidden">{optionName(f.condition, 'weather')}</span>
      {!short && hi !== undefined && <span>{`${deg(hi)}°`}</span>}
    </span>
  );
}

/** The Kids view's line for an event away from home (its own place or a zone): "Swimming: 🌧️ take an umbrella". */
export function AwayWeather({ it, title }: { it: TimeItem | undefined; title: string }) {
  const f = useForecast(it);
  if (!f || f.place === 'home') return null;
  return <p class="kids-weather-at">{t('kids.weather_at', { what: title, icon: emojiOf(f.condition, f.daylight), hint: hintOf(f) })}</p>;
}
