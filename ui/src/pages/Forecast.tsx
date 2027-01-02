// A forecast device's page: the weather now, for the next hours and the
// next days; a solar forecast now, its hours with sun, today and tomorrow;
// electricity prices now and for each hour ahead that has one, in their
// currency, with the rate a price in another currency than the euro was
// converted at, the cheapest hours marked and said in words. The hours stand
// on one line, as many as fit, and "All hours" opens the rest below. The parts
// are found by the values they have, and shown in the module's order.
import type { ComponentChildren } from 'preact';
import { useId, useState } from 'preact/hooks';
import type { Device, Part } from '../api/types';
import { useWidths } from '../kit/fit';
import { Icon } from '../kit/icons';
import { cx } from '../kit/kit';
import { textWidth } from '../kit/textWidth';
import { conditionIcon, fx, nowPart, valuesOn } from '../controls/weather';
import { valueText } from '../controls/values';
import { DASH, date, dayName, hour, list, money, num, time } from '../text/format';
import { optionName, valueName } from '../text/names';
import { t } from '../text/t';

const HOUR = 3600e3;
const HALF_DAY = 12 * HOUR;

const text = (cap: string, value: string, x: unknown) => (x === undefined ? DASH : valueText(cap, value, x));

function Row({ name, value, extra }: { name: string; value: string; extra?: ComponentChildren }) {
  return (
    <div class="value-row">
      <span class="value-name">{name}</span>
      <span class="value-data num">
        {value}
        {extra}
      </span>
      <span class="value-when" />
    </div>
  );
}

/** One hour of the line. */
interface Slot {
  id: string;
  /** When it starts. */
  starts: string;
  value: string;
  picture?: ComponentChildren;
  /** Under the value: the rain of the hour. */
  under?: string;
  cheapest?: boolean;
}

/** The narrowest an hour is and the room between two, in pixels: six on a phone 360 px wide; closer where that shows every hour on the line. */
const SLOT = 45;
const SLOT_TIGHT = 40;
const SLOT_GAP = 4;
const PHONE = 6;

/** How many of `count` hours a line of `room` pixels holds, each `wide` with its words; on a phone six, where the words may break. */
export const perLine = (room: number, wide: number, count = Infinity) => {
  const of = (least: number, w = wide) => Math.floor((room + SLOT_GAP) / (Math.max(w, least) + SLOT_GAP));
  return of(SLOT_TIGHT) >= count ? count : Math.max(1, of(SLOT), Math.min(PHONE, of(SLOT, 0)));
};

/** The next hours on one line, as many as fit, and "All hours" with the rest below in lines of as many; a day's name stands where it begins. */
function Hours({ slots }: { slots: Slot[] }) {
  const [all, setAll] = useState(false);
  const id = useId();
  const { box, room } = useWidths([]);
  const size = (room ?? 0) < 480 ? 13 : 15;
  const wide = Math.max(...slots.map((x) => Math.max(textWidth(x.value, size, x.cheapest), textWidth(hour(x.starts), 12), textWidth(x.under ?? '', 12))));
  const line = room ? perLine(room, wide, slots.length) : slots.length;
  const shown = all ? slots : slots.slice(0, line);
  /** Whether an hour on the line of the hour `i` has something under its value: then each has the room for it. */
  const under = (i: number) => shown.slice(i - (i % line), i - (i % line) + line).some((x) => x.under);
  return (
    <div class="stack-sm">
      <div class="forecast-line" ref={box}>
        <ul class="forecast-hours" id={id} style={{ gridTemplateColumns: `repeat(${line}, minmax(0, 1fr))`, fontSize: `${size / 16}rem` }}>
          {shown.map((x, i) => {
            const day = dayName(x.starts, 'short');
            return (
              <li class={cx('forecast-hour', x.cheapest && 'is-cheapest')} key={x.id}>
                {day !== dayName(i ? slots[i - 1]!.starts : Date.now(), 'short') && <span class="forecast-hour-day">{day}</span>}
                <span class="forecast-hour-when">{hour(x.starts)}</span>
                {x.picture}
                <span class="num">
                  {x.value}
                  {x.cheapest && <span class="visually-hidden"> {t('energy.plan_why_cheapest')}</span>}
                </span>
                {under(i) && <span class="forecast-hour-under num">{x.under ?? '\u00a0'}</span>}
              </li>
            );
          })}
        </ul>
      </div>
      {slots.length > line && (
        <button type="button" class="btn btn-quiet btn-sm forecast-all" aria-expanded={all} aria-controls={id} onClick={() => setAll(!all)}>
          {t('forecast.all_hours')}
          <Icon name={all ? 'up' : 'down'} size={16} />
        </button>
      )}
    </div>
  );
}

export function WeatherForecast({ device }: { device: Device }) {
  const w = (part: string, v: string) => fx(device, part, 'weather', v);
  const now = nowPart(device, 'weather');
  const cond = w(now, 'condition');
  const dir = w(now, 'wind_direction');
  // An hour has a start and a temperature; a day its highest and lowest.
  const has = (v: string) => (p: Part) => valuesOn(p, 'weather')?.includes(v) ?? false;
  const hours = device.parts.filter((p) => has('starts')(p) && !has('temperature_max')(p));
  const days = device.parts.filter(has('temperature_max'));
  const dayLabel = (id: string, starts: unknown) =>
    id === 'today' ? t('forecast.today') : id === 'tomorrow' ? t('forecast.tomorrow') : typeof starts === 'string' ? dayName(Date.parse(starts) + HALF_DAY) : DASH;
  return (
    <div class="stack forecast">
      <div class="forecast-now">
        <Icon name={conditionIcon(cond, w(now, 'daylight'))} size={48} />
        <div>
          <div class="forecast-temp num">{text('weather', 'temperature', w(now, 'temperature'))}</div>
          <div>{typeof cond === 'string' ? optionName(cond) : t('forecast.none')}</div>
        </div>
      </div>
      <div class="values">
        {['precipitation', 'wind_speed', 'humidity', 'cloud_cover', 'pressure'].map((v) => {
          const x = w(now, v);
          if (x === undefined) return null;
          const arrow =
            v === 'wind_speed' && typeof dir === 'number' ? (
              <span class="forecast-wind" style={{ transform: `rotate(${dir}deg)` }} title={t('forecast.wind_from', { direction: valueText('weather', 'wind_direction', dir) })}>
                <Icon name="arrowdown" size={16} label={t('forecast.wind_from', { direction: valueText('weather', 'wind_direction', dir) })} />
              </span>
            ) : undefined;
          return <Row name={valueName('weather', v)} value={valueText('weather', v, x)} extra={arrow} key={v} />;
        })}
      </div>
      {hours.length > 0 && (
        <>
          <h3 class="control-title">{t('forecast.hours')}</h3>
          <Hours
            slots={hours.flatMap((p): Slot[] => {
              const starts = w(p.id, 'starts');
              if (typeof starts !== 'string') return [];
              const c = w(p.id, 'condition');
              const mm = w(p.id, 'precipitation');
              return [
                {
                  id: p.id,
                  starts,
                  value: text('weather', 'temperature', w(p.id, 'temperature')),
                  picture: <Icon name={conditionIcon(c, w(p.id, 'daylight'))} size={24} label={typeof c === 'string' ? optionName(c) : undefined} />,
                  under: typeof mm === 'number' && mm > 0 ? valueText('weather', 'precipitation', mm) : undefined,
                },
              ];
            })}
          />
        </>
      )}
      {days.length > 0 && (
        <>
          <h3 class="control-title">{t('forecast.days')}</h3>
          <div class="values">
            {days.map((p) => {
              const c = w(p.id, 'condition');
              if (c === undefined) return null;
              const mm = w(p.id, 'precipitation');
              return (
                <div class="value-row forecast-day" key={p.id}>
                  <span class="value-name">{dayLabel(p.id, w(p.id, 'starts'))}</span>
                  <span class="value-data num">
                    <Icon name={conditionIcon(c, true)} size={20} label={optionName(String(c))} />
                    {t('forecast.range', { high: text('weather', 'temperature_max', w(p.id, 'temperature_max')), low: text('weather', 'temperature_min', w(p.id, 'temperature_min')) })}
                  </span>
                  <span class="value-when num forecast-rain">{typeof mm === 'number' && mm > 0 ? valueText('weather', 'precipitation', mm) : ''}</span>
                </div>
              );
            })}
          </div>
        </>
      )}
      {device.maker && <p class="muted small">{t('forecast.source', { source: device.maker })}</p>}
    </div>
  );
}

/** A price has four decimals, two from ten on: "DKK 0.3120/kWh", "¥31.50/kWh". */
const decimals = (x: number) => (Math.abs(x) >= 10 ? 2 : 4);
const price = (x: number, currency: string) => `${money(x, currency, decimals(x))}/kWh`;
/** A currency as an amount of it is marked: "£", "DKK". */
const sign = (currency: string) => money(0, currency, 0).replace(/[\p{Nd}\s]/gu, '');

/** The hours of a price, the cheapest ones marked, none where every hour costs the same, and in words when they are: "3:00 AM–5:00 AM", with its day past today. */
export function cheapestOf(hours: { starts: string; price: number }[]): { at: Set<string>; price?: number; when: string } {
  const least = Math.min(...hours.map((x) => x.price));
  const best = hours.filter((x) => x.price === least);
  if (!hours.length || best.length === hours.length) return { at: new Set(), when: '' };
  const runs: { from: number; to: number }[] = [];
  for (const x of best) {
    const from = Date.parse(x.starts);
    const last = runs.at(-1);
    if (last?.to === from) last.to += HOUR;
    else runs.push({ from, to: from + HOUR });
  }
  const say = ({ from, to }: { from: number; to: number }) => `${date(from) === date(Date.now()) ? '' : `${dayName(from)} `}${time(from)}–${time(to)}`;
  return { at: new Set(best.map((x) => x.starts)), price: least, when: list(runs.map(say)) };
}

export function PriceForecast({ device }: { device: Device }) {
  const now = device.parts.find((p) => p.id === 'now') ?? device.parts[0];
  const hours = device.parts.flatMap((p) => {
    const starts = fx(device, p.id, 'electricity_price', 'starts');
    const x = fx(device, p.id, 'electricity_price', 'price');
    return p !== now && typeof starts === 'string' && typeof x === 'number' ? [{ id: p.id, starts, price: x }] : [];
  });
  const cheapest = cheapestOf(hours);
  const of = (v: string) => (now ? fx(device, now.id, 'electricity_price', v) : undefined);
  // A part that says no currency is in euros.
  const currency = typeof of('currency') === 'string' ? String(of('currency')) : 'EUR';
  const rate = of('exchange_rate');
  const day = of('exchange_rate_day');
  const nowPrice = of('price');
  return (
    <div class="stack forecast">
      <h3 class="control-title">{t('forecast.now')}</h3>
      <div class="values">
        <Row name={valueName('electricity_price', 'price')} value={typeof nowPrice === 'number' ? price(nowPrice, currency) : DASH} />
      </div>
      {hours.length > 0 ? (
        <>
          <h3 class="control-title">
            {t('forecast.hours')} <span class="forecast-unit">{sign(currency)}/kWh</span>
          </h3>
          {cheapest.price !== undefined && <p class="small forecast-cheapest">{t('forecast.cheapest', { when: cheapest.when, price: price(cheapest.price, currency) })}</p>}
          <Hours slots={hours.map((x) => ({ id: x.id, starts: x.starts, value: num(x.price, decimals(x.price), decimals(x.price)), cheapest: cheapest.at.has(x.starts) }))} />
        </>
      ) : null}
      {typeof rate === 'number' && currency !== 'EUR' && (
        <p class="muted small">{typeof day === 'string' ? t('forecast.rate_ecb', { rate: num(rate, 6), currency, day: date(`${day}T12:00:00Z`) }) : t('forecast.rate_typed', { rate: num(rate, 6), currency })}</p>
      )}
      {device.maker && <p class="muted small">{t('forecast.source', { source: device.maker })}</p>}
    </div>
  );
}

export function SolarForecast({ device }: { device: Device }) {
  const s = (part: string, v: string) => fx(device, part, 'solar_forecast', v);
  const peak = (part: string) => {
    const power = s(part, 'peak_power');
    const at = s(part, 'peak_at');
    return typeof power === 'number' && typeof at === 'string' ? t('forecast.peak', { power: valueText('solar_forecast', 'peak_power', power), time: time(at) }) : DASH;
  };
  const part = (id: string) => device.parts.some((p) => p.id === id);
  // The hours ahead with sun: an hour has a start and its power.
  const sunny = device.parts.flatMap((p): Slot[] => {
    const x = s(p.id, 'power');
    const starts = s(p.id, 'starts');
    return typeof starts === 'string' && typeof x === 'number' && x > 0 ? [{ id: p.id, starts, value: valueText('solar_forecast', 'power', x) }] : [];
  });
  return (
    <div class="stack forecast">
      <h3 class="control-title">{t('forecast.now')}</h3>
      <div class="values">
        <Row name={valueName('solar_forecast', 'power')} value={text('solar_forecast', 'power', s(nowPart(device, 'solar_forecast'), 'power'))} />
      </div>
      {sunny.length > 0 && (
        <>
          <h3 class="control-title">{t('forecast.hours')}</h3>
          <Hours slots={sunny} />
        </>
      )}
      {part('today') && (
        <>
          <h3 class="control-title">{t('forecast.today')}</h3>
          <div class="values">
            <Row name={valueName('solar_forecast', 'energy')} value={text('solar_forecast', 'energy', s('today', 'energy'))} />
            <Row name={valueName('solar_forecast', 'energy_remaining')} value={text('solar_forecast', 'energy_remaining', s('today', 'energy_remaining'))} />
            <Row name={valueName('solar_forecast', 'peak_power')} value={peak('today')} />
          </div>
        </>
      )}
      {part('tomorrow') && (
        <>
          <h3 class="control-title">{t('forecast.tomorrow')}</h3>
          <div class="values">
            <Row name={valueName('solar_forecast', 'energy')} value={text('solar_forecast', 'energy', s('tomorrow', 'energy'))} />
            <Row name={valueName('solar_forecast', 'peak_power')} value={peak('tomorrow')} />
          </div>
        </>
      )}
      {device.maker && <p class="muted small">{t('forecast.source', { source: device.maker })}</p>}
    </div>
  );
}
