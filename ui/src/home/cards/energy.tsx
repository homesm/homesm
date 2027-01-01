// The energy card, a chunk of its own loaded with the first one shown: the
// power now, live, of a device (its part, or all its parts) or of the home
// (what it uses now, from the live topic `energy`, energy/live.tsx: its home
// use, else what its parts draw, measured and estimated; not known below
// zero, with a line that a source is not counted yet), with "0.8 kW to the
// grid" while the home returns energy and greyed, said for a screen reader
// too, when the grid's value is the last known; from wide, a device's
// today's energy and cost, and for the home its headline in their place
// (today against a usual day of its weekday, which says today's amount,
// pages/energy/Headline.tsx, a chunk of its own loaded when first shown, read
// again in each new hour; the line of today only when the headline cannot be
// read); from large, the home's
// flow picture of now (energy/Flow.tsx, fitted to the card) and each of the last 24 hours as bars: with the home's grid
// as Electricity's, above zero what was drawn, produced and discharged and
// below it what charged the battery and was returned, each in its colour,
// else what was measured and estimated together. A device's today and
// the hours come from `GET /energy`, read when the card is shown and again
// when the next hour begins (an exact timer), as the core keeps its figures
// by the hour; the home's today is the live topic's `today`, else the day's
// answer as `GET /energy` gives it. At full size, the home's card adds
// tonight's plan line (energy/plan/PlanLine.tsx). While energy is off in the
// home the card is drawn only while the home screen is arranged (Card.tsx),
// saying that energy is off, and reads nothing.
import type { ComponentType } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { api } from '../../api/client';
import type { Device, EnergyUse, Part } from '../../api/types';
import { Flow } from '../../energy/Flow';
import { SourceMissing, homeWatts, liveFlow, useEnergyLive } from '../../energy/live';
import { devices, reading, valuesTick } from '../../state/live';
import { energyOn } from '../../state/system';
import { DASH, list, money, quantity, time } from '../../text/format';
import { t } from '../../text/t';
import { cx } from '../../kit/kit';
import { lazyPart } from '../../kit/lazy';
import { NOT_OWN, deviceById, has, trusted } from '../model';
import { Frame, Gone, type CardProps } from './frame';
import './glance.css';

const HOUR = 3600_000;
/**
 * Tonight's plan line, at the home's card's full size: a chunk of its own,
 * loaded when first shown, with nothing while it loads or when it cannot.
 * Loaded here, not with the Energy page's `quietPart`: a second importer
 * would make that a chunk of its own, which the first load names.
 */
function PlanLine() {
  const [Line, setLine] = useState<ComponentType | null>(null);
  useEffect(() => {
    let live = true;
    import('../../energy/plan/PlanLine').then(
      (m) => live && setLine(() => m.PlanLine),
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, []);
  return Line ? <Line /> : null;
}
/** The bars of the last 24 hours. */
const BARS = 24;
const Headline = lazyPart(() => import('../../pages/energy/Headline').then((m) => m.Headline));
/** The height the large card's flow picture is fitted to. */
const FLOW_HEIGHT = 240;

/** A part whose power a device's card adds up. */
type Measured = { device: Device; part: Part };

/** The parts whose power a device's card adds up: its part, or all its parts that measure power. */
export function powerParts(device: string, part: string | undefined): Measured[] {
  const d = deviceById.value.get(device);
  return d ? d.parts.filter((p) => (!part || p.id === part) && has(p, 'power_measurement')).map((p) => ({ device: d, part: p })) : [];
}

/** Whether a device of the home measures power, a home battery's store aside: else the home's card shows today's energy in place of its power now. */
export const homeMeasuresPower = (all: Device[]) => all.some((d) => !NOT_OWN.includes(d.module) && d.parts.some((p) => has(p, 'power_measurement') && !has(p, 'energy_storage')));

/** The power of the parts together, of those with a reading, each signed as it measures it. */
export function addedPower(parts: Measured[], read: (m: Measured) => number | undefined): number | undefined {
  let power: number | undefined;
  for (const m of parts) {
    const w = read(m);
    if (w !== undefined) power = (power ?? 0) + w;
  }
  return power;
}


/** Today's figures of a device's answer: its last day, with that day's share of the fixed charges. */
function today(u: EnergyUse): { wh: number; cost?: string } | null {
  const d = u.days[u.days.length - 1];
  if (!d) return null;
  const fixed = u.fixed_cost !== undefined && u.days_charged ? u.fixed_cost / u.days_charged : 0;
  return { wh: d.measured_wh + d.estimated_wh, cost: u.currency && d.cost !== undefined ? money(d.cost + fixed, u.currency) : undefined };
}

type Hour = NonNullable<EnergyUse['hours']>[number];

/** An hour's streams with the home's grid, as Electricity's bars: above zero drawn, produced and discharged, below it charged and returned. */
const STREAMS = [
  { key: 'drawn_wh', tone: 'grid', name: 'energy.row_drawn' },
  { key: 'produced_wh', tone: 'sun', name: 'energy.series_produced' },
  { key: 'discharged_wh', tone: 'battery', name: 'energy.series_discharged' },
  { key: 'charged_wh', tone: 'battery', name: 'energy.series_charged', below: true },
  { key: 'returned_wh', tone: 'grid', name: 'energy.row_returned', below: true },
] as const;

/**
 * The last 24 hours as bars, the hour now last and marked; with the home's grid each hour's streams as the answer gives them,
 * above and below zero in their colours, else its measured and estimated energy together; a screen reader reads each hour's
 * values from the list beside them.
 */
function Hours({ u }: { u: EnergyUse }) {
  const hours = (u.hours ?? []).slice(-BARS);
  if (!hours.length) return null;
  const w = 10;
  const energy = (wh: number) => quantity(wh, 'watt_hour', 0);
  const grid = !!u.grid;
  const bars = hours.map((h: Hour) =>
    grid
      ? STREAMS.flatMap((s) => {
          const v = h[s.key];
          return typeof v === 'number' && v > 0 ? [{ tone: s.tone, name: s.name, below: 'below' in s, v }] : [];
        })
      : [{ tone: undefined, name: undefined, below: false, v: h.measured_wh + h.estimated_wh }],
  );
  // The scale: the highest reach above zero and the deepest below it fill the height, zero between them (at the foot with nothing below).
  const reach = (below: boolean) => Math.max(0, ...bars.map((b) => b.reduce((a, x) => (x.below === below ? a + x.v : a), 0)));
  const up = Math.max(reach(false), 1);
  const down = reach(true);
  const k = 46 / (up + down);
  const zero = 2 + up * k;
  const text = (h: Hour, i: number) => {
    const b = bars[i]!;
    const energyText = grid && b.length ? list(b.map((x) => t('chart.series_value', { name: t(x.name!), value: energy(x.v) }))) : energy(grid ? 0 : b[0]!.v);
    return t('cards.energy_hour', { time: time(h.start), energy: energyText });
  };
  return (
    <>
      <svg class="energy-hours" viewBox={`0 0 ${BARS * w} 48`} preserveAspectRatio="none" aria-hidden="true">
        {hours.map((h, i) => {
          const x = (BARS - hours.length + i) * w;
          const now = i === hours.length - 1;
          const b = bars[i]!;
          let above = zero;
          let under = zero;
          return (
            <g key={h.start} class={cx('energy-hour', now && 'is-now')}>
              <title>{text(h, i)}</title>
              {grid && now && <rect x={x} y={0} width={w} height={48} class="energy-now-col" />}
              {b.every((s) => s.v <= 0) ? (
                // An hour with nothing is a thin rail, so the 24 hours show as such.
                <rect x={x + 1} y={zero - 1.5} width={w - 2} height={1.5} rx="0.75" class={cx('energy-bar', 'is-zero', !grid && now && 'is-now')} />
              ) : (
                b.map((s) => {
                  // The lone bar of an hour without the grid at least 2 high; a stream at least 1.
                  const ht = Math.max(grid ? 1 : 2, s.v * k);
                  const y = s.below ? under : above - ht;
                  if (s.below) under += ht;
                  else above -= ht;
                  return <rect key={s.name ?? 'all'} x={x + 1} y={y} width={w - 2} height={ht} rx="0.75" class={cx('energy-bar', s.tone && `tone-${s.tone}`, !grid && now && 'is-now')} />;
                })
              )}
            </g>
          );
        })}
        {down > 0 && <line x1={0} x2={BARS * w} y1={zero} y2={zero} class="energy-zero" />}
      </svg>
      <ul class="visually-hidden" aria-label={t('cards.energy_24h')}>
        {hours.map((h, i) => (
          <li key={h.start}>{text(h, i)}</li>
        ))}
      </ul>
    </>
  );
}

export function EnergyCard(props: CardProps<'energy'>) {
  const { card } = props;
  if (!energyOn.value) return <Frame icon="meter" name={card.name || (card.device && deviceById.value.get(card.device)?.name) || t('energy.title')} state={t('energy.off_title')} tone="is-off" />;
  return <Shown {...props} />;
}

/** The card while energy is on. */
function Shown({ card, size }: CardProps<'energy'>) {
  void valuesTick.value;
  const all = devices.value ?? [];
  const device = card.device ? deviceById.value.get(card.device) : undefined;
  const parts = card.device ? powerParts(card.device, card.part) : [];
  // Whether a power now is the card's figure: what a device's parts measure, or the home's, where anything measures power.
  const measures = card.device ? parts.length > 0 : homeMeasuresPower(all);
  const big = size !== 'small';
  // The home's power now is the live topic's, never parts added up here.
  const { live } = useEnergyLive(!card.device);
  const large = size === 'large' || size === 'full';
  // Today's figures where they fit, or in place of a power nothing measures.
  const reads = big || !measures;
  /** The last 24 hours: a device's today and the bars, the home's bars. */
  const [use, setUse] = useState<EnergyUse | null | 'failed'>(null);
  /** The home's day so far, where the live topic gives no `today` of the home's use. */
  const [day, setDay] = useState<EnergyUse | null | 'failed'>(null);
  const hours = card.device ? reads : large;
  const home = !card.device && reads;
  useEffect(() => {
    if ((!hours && !home) || (card.device && !device)) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = () => {
      const now = Date.now();
      if (hours)
        api
          .energy({ from: new Date(now - (BARS - 1) * HOUR).toISOString(), to: new Date(now).toISOString(), ...(card.device ? { device: card.device } : {}) })
          .then(
            (u) => live && setUse(u),
            () => live && setUse('failed'),
          );
      if (home)
        api.energy({ period: 'day' }).then(
          (u) => live && setDay(u),
          () => live && setDay('failed'),
        );
      // Again when the next hour begins.
      timer = setTimeout(read, HOUR - (now % HOUR) + 5_000);
    };
    read();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [hours, home, card.device ?? '']);
  if (card.device && !device) return <Gone name={card.name} />;
  const power = card.device
    ? addedPower(parts, (m) => {
        const r = reading(m.device.id, m.part.id, 'power_measurement', 'power').value;
        return trusted(r) && typeof r!.data === 'number' ? r!.data : undefined;
      })
    : live && homeWatts(live);
  // While the home returns energy, how much goes to the grid; greyed with the grid's value when that is the last known (the topic
  // marks no home part's value so).
  const toGrid = !card.device && live?.grid && live.grid.w < 0 ? -live.grid.w : undefined;
  const stale = !card.device && !!live?.grid?.stale;
  // The home's use below zero is not known: a source is not counted yet.
  const unknown = !card.device && power === null;
  // Today: a device's from its answer; the home's from the live topic, else the day's answer, its figures as given.
  const t0 = live?.today;
  // The home's use below zero reads "Not known", as the pictures say it (wh null).
  const shown: { wh: number | null; cost?: string } | null =
    card.device
      ? use && use !== 'failed'
        ? today(use)
        : null
      : t0?.home_wh !== undefined
        ? { wh: t0.home_wh < 0 ? null : t0.home_wh, cost: t0.currency && t0.cost !== undefined ? money(t0.cost, t0.currency) : undefined }
        : day && day !== 'failed'
          ? { wh: day.home && day.measured_wh < 0 ? null : day.measured_wh + day.estimated_wh, cost: day.currency && day.cost !== undefined ? money(day.cost, day.currency) : undefined }
          : null;
  const whText = (wh: number | null) => (wh === null ? t('energy_flow.not_known') : quantity(wh, 'watt_hour', 1));
  const failed = card.device ? use === 'failed' : day === 'failed';
  const name = card.name || device?.name || t('energy.title');
  const todayText = shown ? [whText(shown.wh), shown.cost].filter(Boolean).join(' · ') : failed ? t('cards.energy_failed') : DASH;
  // The power now, live; with nothing that measures it, today's energy.
  const figure = measures ? (power === undefined ? DASH : power === null ? t('energy_flow.not_known') : quantity(power, 'watt', 0)) : big ? undefined : shown ? whText(shown.wh) : DASH;
  // Today's energy and cost; for the home, from wide the headline says them (today against a usual day), this line only
  // in its place when the headline cannot be read, so that today's amount is not said twice.
  const todayLine = (
    <span class="energy-line">
      <span class="muted">{t('energy.today')}</span>
      <span class="num">{todayText}</span>
    </span>
  );
  const state =
    stale && figure !== undefined ? (
      <>
        {figure}
        <span class="visually-hidden"> {t('cards.energy_stale')}</span>
      </>
    ) : (
      figure
    );
  return (
    <Frame icon="meter" name={name} state={state} href={device ? `/device/${device.id}` : '/energy'} class={cx('card-energy', stale && 'is-stale')}>
      {(big || toGrid !== undefined || unknown) && (
        <div class="card-body energy-body">
          {toGrid !== undefined && <span class="energy-line energy-dir num">{t('cards.energy_to_grid', { power: quantity(toGrid, 'watt', 0) })}</span>}
          {unknown && <SourceMissing class="energy-missing" />}
          {large && live && !card.device && measures && <Flow data={liveFlow(live)} height={FLOW_HEIGHT} />}
          {big && (card.device ? todayLine : <Headline again={Math.floor(Date.now() / HOUR)} failed={todayLine} />)}
          {large && use && use !== 'failed' && <Hours u={use} />}
          {size === 'full' && !card.device && <PlanLine />}
        </div>
      )}
    </Frame>
  );
}
