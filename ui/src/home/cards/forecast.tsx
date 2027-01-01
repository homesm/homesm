// A forecast card: the weather now with the next hours or days side by side
// under it, as many as the card's width holds (cards.css works that out from
// the width it really has: 2 or 3 on a card of one column, two rows on a
// large one), and where a taller card beside a wide one leaves room between
// them, the next days there, as many as fit; a solar forecast's power now
// and energy today and tomorrow.
// Parts are found by the values they have, as on the device's page
// (pages/Forecast.tsx).
import { useLocation } from 'wouter-preact';
import type { Device } from '../../api/types';
import { Icon } from '../../kit/icons';
import { conditionIcon, fx, isSolarForecast, nowPart, slotParts } from '../../controls/weather';
import { valueText } from '../../controls/values';
import { DASH, dayName, hour } from '../../text/format';
import { optionName } from '../../text/names';
import { t } from '../../text/t';
import type { CardSize } from '../cards';
import { Frame, Gone, partFor, type CardProps } from './frame';

const HALF_DAY = 12 * 3600e3;
/** The most hours or days a card draws (the contract's `count`); the width leaves out those that do not fit. */
const MAX_SLOTS = 12;

const text = (cap: string, value: string, x: unknown) => (x === undefined ? DASH : valueText(cap, value, x));

function Solar({ device, name, size }: { device: Device; name: string; size: CardSize }) {
  const s = (part: string, v: string) => fx(device, part, 'solar_forecast', v);
  const power = s(nowPart(device, 'solar_forecast'), 'power');
  const rows = (['today', 'tomorrow'] as const).filter((id) => device.parts.some((p) => p.id === id));
  return (
    <Frame icon="sun" name={name} state={text('solar_forecast', 'power', power)} href={`/device/${device.id}`} tone={power === undefined && 'is-off'}>
      {size !== 'small' && rows.length > 0 && (
        <div class="card-body forecast-row">
          {rows.map((id) => (
            <span class="forecast-slot" key={id}>
              <span class="small muted">{id === 'today' ? t('forecast.today') : t('forecast.tomorrow')}</span>
              <span class="num">{text('solar_forecast', 'energy', s(id, 'energy'))}</span>
            </span>
          ))}
        </div>
      )}
    </Frame>
  );
}

export function ForecastCard({ card, size }: CardProps<'forecast'>) {
  const [, go] = useLocation();
  const p = partFor(card);
  if (!p) return <Gone name={card.name} />;
  const { device } = p;
  const name = card.name || device.name;
  if (isSolarForecast(device)) return <Solar device={device} name={name} size={size} />;
  const w = (part: string, v: string) => fx(device, part, 'weather', v);
  const now = nowPart(device, 'weather');
  const cond = w(now, 'condition');
  const view = card.options?.view ?? 'hours';
  const slots = slotParts(device, view).slice(0, Math.min(card.options?.count ?? MAX_SLOTS, MAX_SLOTS));
  const words = typeof cond === 'string' ? optionName(cond) : t('forecast.none');
  const high = w('today', 'temperature_max');
  const low = w('today', 'temperature_min');
  const range = typeof high === 'number' && typeof low === 'number' ? t('forecast.range', { high: text('weather', 'temperature_max', high), low: text('weather', 'temperature_min', low) }) : '';
  // The days that may stand between the two: not the one shown as now.
  const spare = size === 'wide' && view === 'hours' && slots.length ? slotParts(device, 'days').filter((x) => x.id !== 'today') : [];
  const dayLabel = (id: string, starts: unknown) =>
    id === 'today' ? t('forecast.today') : id === 'tomorrow' ? t('forecast.tomorrow') : typeof starts === 'string' ? dayName(Date.parse(starts) + HALF_DAY, 'short') : DASH;
  return (
    <div class={`tile tile-sensor card card-forecast${cond === undefined ? ' is-off' : ''}`}>
      <button type="button" class="tile-main forecast-now-card" onClick={() => go(`/device/${device.id}`)}>
        <span class="forecast-big">
          <Icon name={conditionIcon(cond, w(now, 'daylight'))} size={size === 'small' ? 28 : 40} label={words} />
          <span class="tile-value num">{text('weather', 'temperature', w(now, 'temperature'))}</span>
        </span>
        <span class="tile-name">{name}</span>
        <span class="tile-state">{range ? `${words} · ${range}` : words}</span>
      </button>
      {spare.length > 0 && (
        <ul class="card-body forecast-spare" aria-label={t('forecast.days')}>
          <li aria-hidden="true" />
          {spare.map((x) => {
            const c = w(x.id, 'condition');
            return (
              <li key={x.id}>
                <span>{dayLabel(x.id, w(x.id, 'starts'))}</span>
                <Icon name={conditionIcon(c, true)} size={18} label={typeof c === 'string' ? optionName(c) : undefined} />
                <span class="num">
                  {t('forecast.range', { high: text('weather', 'temperature_max', w(x.id, 'temperature_max')), low: text('weather', 'temperature_min', w(x.id, 'temperature_min')) })}
                </span>
              </li>
            );
          })}
        </ul>
      )}
      {slots.length > 0 && (
        <ul
          class={`card-body forecast-row${size === 'large' ? ' is-two' : ''}`}
          style={size === 'large' ? { '--half': Math.ceil(slots.length / 2) } : undefined}
          aria-label={view === 'days' ? t('forecast.days') : t('forecast.hours')}
        >
          {slots.map((x) => {
            const c = w(x.id, 'condition');
            const starts = w(x.id, 'starts');
            const hi = text('weather', 'temperature_max', w(x.id, 'temperature_max'));
            const lo = text('weather', 'temperature_min', w(x.id, 'temperature_min'));
            return (
              <li class="forecast-slot" key={x.id}>
                <span class="forecast-slot-when">{view === 'days' ? dayLabel(x.id, starts) : typeof starts === 'string' ? hour(starts) : DASH}</span>
                <Icon name={conditionIcon(c, view === 'days' ? true : w(x.id, 'daylight'))} size={22} label={typeof c === 'string' ? optionName(c) : undefined} />
                {view === 'days' ? (
                  <>
                    <span class="visually-hidden">{t('forecast.range', { high: hi, low: lo })}</span>
                    <span class="num small" aria-hidden="true">{hi}</span>
                    <span class="num forecast-slot-low" aria-hidden="true">{lo}</span>
                  </>
                ) : (
                  <span class="num small">{text('weather', 'temperature', w(x.id, 'temperature'))}</span>
                )}
              </li>
            );
          })}
        </ul>
      )}
      {size !== 'small' && !slots.length && (
        <p class="card-body small muted">{t(view === 'days' ? 'cards.no_days' : 'cards.no_hours')}</p>
      )}
    </div>
  );
}
