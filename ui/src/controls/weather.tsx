// Forecasts from online services. A weather device has a part for now, one
// per hour ahead (hour_1 …) and one per day (today, tomorrow, day_2 …); a
// solar forecast has now, one per hour ahead, today and tomorrow; prices
// now and one per hour ahead. Their tiles say what is now
// and what today brings; the device page lists the hours and days
// (pages/Forecast.tsx).
import { useLocation } from 'wouter-preact';
import type { Device, Part } from '../api/types';
import { Icon, type IconName } from '../kit/icons';
import { cx } from '../kit/kit';
import { reading } from '../state/live';
import { DASH } from '../text/format';
import { optionName } from '../text/names';
import { t } from '../text/t';
import { qualityText, valueText } from './values';

const capOn = (d: Device, cap: string) => d.parts.some((p) => p.capabilities.some((c) => c.capability === cap));
export const isWeather = (d: Device) => capOn(d, 'weather');
export const isSolarForecast = (d: Device) => capOn(d, 'solar_forecast');
export const isPrices = (d: Device) => capOn(d, 'electricity_price');

/** The optional values a part has of a capability; undefined when it lacks the capability. */
export const valuesOn = (p: Part, cap: string) => {
  const c = p.capabilities.find((x) => x.capability === cap);
  return c ? (c.values ?? []) : undefined;
};

/** A weather forecast's parts for the hours ahead (each with its start) or for the days (each with its highest). */
export function slotParts(d: Device, view: 'hours' | 'days'): Part[] {
  const has = (p: Part, v: string) => valuesOn(p, 'weather')?.includes(v) ?? false;
  return d.parts.filter((p) => (view === 'days' ? has(p, 'temperature_max') : has(p, 'starts') && !has(p, 'temperature_max')));
}

/** The part that is now: the weather without a start or a day's highest, the solar forecast with its power. */
export function nowPart(d: Device, cap: string): string {
  const now = d.parts.find((p) => {
    const v = valuesOn(p, cap);
    return v && (cap === 'weather' ? !v.includes('starts') && !v.includes('temperature_max') : v.includes('power') && !v.includes('starts'));
  });
  return now?.id ?? 'now';
}

/** A forecast value that can be used: undefined when it has no reading or cannot be trusted. */
export function fx(d: Device, part: string, cap: string, value: string): unknown {
  const r = reading(d.id, part, cap, value).value;
  return r && (r.quality === 'fresh' || r.quality === 'stale') && r.data !== null ? r.data : undefined;
}

const ICON: Record<string, IconName> = {
  clear: 'sun',
  mostly_clear: 'cloudsun',
  partly_cloudy: 'cloudsun',
  cloudy: 'cloud',
  fog: 'fog',
  light_rain: 'rain',
  rain: 'rain',
  heavy_rain: 'rain',
  sleet: 'sleet',
  light_snow: 'snow',
  snow: 'snow',
  heavy_snow: 'snow',
  thunderstorm: 'storm',
};

/** The picture of a condition, with the moon instead of the sun at night. */
export function conditionIcon(cond: unknown, daylight: unknown): IconName {
  const i = ICON[String(cond)] ?? 'cloud';
  if (daylight !== false) return i;
  return i === 'sun' ? 'moon' : i === 'cloudsun' ? 'cloudmoon' : i;
}

const num = (cap: string, value: string, x: unknown) => (typeof x === 'number' ? valueText(cap, value, x) : DASH);

function ForecastTile({ device, name, icon, value, state, trusted, quality }: { device: Device; name?: string; icon: IconName; value: string; state: string; trusted: boolean; quality: string | null }) {
  const [, go] = useLocation();
  return (
    <div class={cx('tile', 'tile-sensor', !trusted && 'is-off')}>
      <button type="button" class="tile-main" onClick={() => go(`/device/${device.id}`)} aria-label={`${name || device.name}: ${value}, ${state}`}>
        <span class="tile-icon">
          <Icon name={icon} size={22} />
        </span>
        <span class="tile-name">{name || device.name}</span>
        <span class="tile-value num">{value}</span>
        <span class="tile-state">{state}</span>
        {quality && <span class="tile-quality">{quality}</span>}
      </button>
    </div>
  );
}

/** The weather now and today's highest and lowest; `name` is a card's own. */
export function WeatherTile({ device, name }: { device: Device; name?: string }) {
  const now = nowPart(device, 'weather');
  const cond = fx(device, now, 'weather', 'condition');
  const high = fx(device, 'today', 'weather', 'temperature_max');
  const low = fx(device, 'today', 'weather', 'temperature_min');
  const r = reading(device.id, now, 'weather', 'condition').value;
  const words = typeof cond === 'string' ? optionName(cond) : t('forecast.none');
  const range = typeof high === 'number' && typeof low === 'number' ? t('forecast.range', { high: num('weather', 'temperature_max', high), low: num('weather', 'temperature_min', low) }) : '';
  return (
    <ForecastTile
      device={device}
      name={name}
      icon={conditionIcon(cond, fx(device, now, 'weather', 'daylight'))}
      value={num('weather', 'temperature', fx(device, now, 'weather', 'temperature'))}
      state={range ? `${words} · ${range}` : words}
      trusted={cond !== undefined}
      quality={r?.quality === 'fresh' ? null : qualityText(r ?? undefined, device)}
    />
  );
}

/** The power expected now and the energy expected today; `name` is a card's own. */
export function SolarTile({ device, name }: { device: Device; name?: string }) {
  const now = nowPart(device, 'solar_forecast');
  const power = fx(device, now, 'solar_forecast', 'power');
  const energy = fx(device, 'today', 'solar_forecast', 'energy');
  const r = reading(device.id, now, 'solar_forecast', 'power').value;
  return (
    <ForecastTile
      device={device}
      name={name}
      icon="sun"
      value={num('solar_forecast', 'power', power)}
      state={typeof energy === 'number' ? t('forecast.solar_today', { energy: num('solar_forecast', 'energy', energy) }) : power === undefined ? t('forecast.none') : ''}
      trusted={power !== undefined || energy !== undefined}
      quality={r?.quality === 'fresh' ? null : qualityText(r ?? undefined, device)}
    />
  );
}
