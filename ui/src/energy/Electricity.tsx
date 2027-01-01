// The Energy page's Electricity tab, a chunk of its own loaded when first
// opened (energy/slots.tsx). The period's electricity as bars, an hour each
// for a period of at most 48 hours (`hours` of the answer: today, a day
// before it, two chosen days), a month each for a year (`months`, asked with
// `group=month`), else a day each (a week, a month, a billing cycle, a
// longer chosen period), each over its own period in the home's time zone,
// the one still running inside the chart (pages/Chart.tsx); with a
// comparison, the period compared as a faint mark over each bar, laid over
// the period shown by place: an hour by its local clock time, a day by its
// date counted from the period's first, a month by its month (energy/than.ts
// names it). With the home's
// grid (`grid`), above zero what was drawn from the grid, produced by the sun
// and discharged from the battery, below it what charged the battery and was
// returned to the grid, each in its colour and as the answer gives it; without
// it, what was measured and what was estimated stacked, the estimate hatched.
// For a day, a faint mark over each hour the morning's solar forecast covered,
// a line with the forecast against what the sun gave so far (or why there is
// none), and the day's power profile (energy/profile.tsx).
// Then the sun and the battery (with `solar` or `battery`): self-sufficiency
// and self-consumption with their formulas under an (i), the sun's figures
// and what it saved (beside the cost, never in it), the battery's figures and
// its losses; and CO₂ (with `co2`): the period's grams, beside them the
// grid's low-carbon share where the answer has one, the hours with no
// intensity, the source and, for a day or a week, the cleaner hours as a
// strip of the source's hourly intensity. "Save as CSV" under the bars names
// its file by them and the period: energy-hours-2026-11-28, energy-days-2026-11,
// energy-months-2026. An hour bar a person corrected says so in the readout
// and the table ("Corrected on 3 Dec by Amy", energy/fixes/hours.ts, loaded
// only when the answer counts corrected hours); on a day, whoever may
// configure a meter's device has "Correct an hour" (energy/fixes/FixSheet.tsx,
// loaded when opened). Nothing is added up here.
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { EnergyUse } from '../api/types';
import { dayOf, daysBetween, homeZone, instant, minuteOf } from '../calendar/time';
import { deviceById, has } from '../home/model';
import { Button, Card, IconButton } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { devices } from '../state/live';
import { may } from '../state/system';
import { convert, dayName, list, percent, quantity, time } from '../text/format';
import { t, type Key } from '../text/t';
import { Chart, type Bars } from '../pages/Chart';
import { HOUR, periodsOf, tickX, timeTicks, type PeriodKind } from '../pages/chartKit';
import { cost } from '../pages/energyParts';
import { thanOf } from './than';
import { ProfileCard, forecastLine, readAt } from './profile';
import type { EnergyContext } from './slots';
import './electricity.css';

/** An hour, a day or a month of the answer (a month with its own `end`): what was measured and estimated, and with the home's balance its streams. */
type Row = Pick<NonNullable<EnergyUse['hours']>[number], 'start' | 'measured_wh' | 'estimated_wh' | 'drawn_wh' | 'returned_wh' | 'produced_wh' | 'charged_wh' | 'discharged_wh'> & { end?: string };

/** Months from one day's month to another's. */
const monthsBetween = (a: string, b: string) => (Number(b.slice(0, 4)) - Number(a.slice(0, 4))) * 12 + Number(b.slice(5, 7)) - Number(a.slice(5, 7));

/**
 * Where each row stands in its period, for a compared period's rows to meet the ones shown: a month by its month counted from the
 * period's first, a day by its date counted from the period's first day, an hour by that and its local clock time, the hour a
 * clock change repeats by its order. The period's first day is the one nearest its start (the hours before a chosen period may
 * start an hour off midnight).
 */
function placesOf(rows: Row[], kind: PeriodKind, from: string, tz: string): string[] {
  const first = dayOf(Date.parse(from) + 12 * HOUR, tz);
  const seen = new Map<string, number>();
  return rows.map((r) => {
    const day = dayOf(r.start, tz);
    if (kind === 'month') return String(monthsBetween(first, day));
    const date = String(daysBetween(first, day));
    if (kind !== 'hour') return date;
    const clock = `${date} ${minuteOf(Date.parse(r.start), tz)}`;
    const n = seen.get(clock) ?? 0;
    seen.set(clock, n + 1);
    return `${clock} ${n}`;
  });
}

/** The compared period's rows (`theirs`, from `theirFrom`) laid over the rows shown (from `from`) by their places (placesOf): none for a row shown with no partner. */
export function laidOver(rows: Row[], from: string, theirs: Row[], theirFrom: string, kind: PeriodKind, tz = homeZone()): (Row | undefined)[] {
  const at = new Map(placesOf(theirs, kind, theirFrom, tz).map((p, i) => [p, theirs[i]]));
  return placesOf(rows, kind, from, tz).map((p) => at.get(p));
}

/**
 * The bars of rows by hour, day or month, each over its own period (a month's from its `start` to its `end`, as the answer cuts
 * it). With the home's grid (`grid`): drawn from the grid, produced by the sun and discharged from the battery above zero,
 * charged into the battery and returned to the grid below it, each as the answer gives it, the drawn always and each other one
 * when it holds energy; without it, what was measured and, when the period has any, what was estimated, hatched, stacked on it.
 * Over the hours, `lines`: the morning's forecast, a faint mark each over its hour. With `compared`, its rows laid over the ones
 * shown (laidOver), the period compared as a faint mark over each bar with a partner: what it drew from the grid with `grid`,
 * else what it measured; left out where none of them has it (a grid added since).
 */
export function electricityBars(rows: Row[], kind: PeriodKind, grid: boolean, lines: Bars['lines'] = [], compared?: { name: string; rows: (Row | undefined)[] }): Bars {
  const periods = rows.every((r) => r.end)
    ? rows.map((r) => ({ start: Date.parse(r.start), end: Date.parse(r.end!) }))
    : periodsOf(
        rows.map((r) => Date.parse(r.start)),
        kind,
      );
  const theirs = compared && periods.map((p, i) => ({ ...p, value: (grid ? compared.rows[i]?.drawn_wh : compared.rows[i]?.measured_wh) ?? null }));
  if (compared && theirs!.some((x) => x.value !== null)) lines = [...lines, { name: compared.name, tone: 'rest', look: 'faint', steps: theirs! }];
  if (grid) {
    const of = (k: 'drawn_wh' | 'returned_wh' | 'produced_wh' | 'charged_wh' | 'discharged_wh') => rows.map((r) => r[k] ?? null);
    const series: (Bars['series'][number] & { always?: boolean })[] = [
      { name: t('energy.row_drawn'), values: of('drawn_wh'), tone: 'grid', always: true },
      { name: t('energy.series_produced'), values: of('produced_wh'), tone: 'sun' },
      { name: t('energy.series_discharged'), values: of('discharged_wh'), tone: 'battery' },
      { name: t('energy.series_charged'), values: of('charged_wh'), tone: 'battery', below: true },
      { name: t('energy.row_returned'), values: of('returned_wh'), tone: 'grid', below: true },
    ];
    return { unit: 'watt_hour', periods, series: series.filter((s) => s.always || s.values.some((v) => v !== null && v > 0)).map(({ always: _, ...s }) => s), lines };
  }
  const estimated = rows.some((r) => r.estimated_wh > 0);
  return {
    unit: 'watt_hour',
    periods,
    series: [
      { name: t('energy.measured_series'), values: rows.map((r) => r.measured_wh), tone: 'home' },
      ...(estimated ? [{ name: t('energy.estimated'), values: rows.map((r) => r.estimated_wh), tone: 'estimated' as const, hatched: true }] : []),
    ],
    lines,
  };
}

/** Correct an hour: loaded when opened. */
const FixSheet = lazyPart(() => import('./fixes/FixSheet').then((m) => m.FixSheet));

/** Whether the person may correct an hour of some meter: configure for a device with an energy meter. */
const mayFix = () => (devices.value ?? []).some((d) => d.module !== 'homes' && d.parts.some((p) => has(p, 'energy_meter')) && may('configure', { device: d.id, place: d.place }));

/** Each corrected hour's words by its start, for hour bars whose answer counts corrected hours; read again with each answer, the last kept meanwhile. */
function useCorrected(use: EnergyUse, by: PeriodKind): Map<number, string> | null {
  const [words, setWords] = useState<Map<number, string> | null>(null);
  useEffect(() => {
    if (by !== 'hour' || !use.flags?.corrected) return setWords(null);
    let live = true;
    import('./fixes/hours').then((m) => m.correctedHours(use)).then(
      (w) => live && setWords(w),
      () => live && setWords(null),
    );
    return () => {
      live = false;
    };
  }, [use]);
  return words;
}

/** By the hour when the answer has its hours, by the month when it has its months (`group=month`), else by the day. */
const byOf = (use: EnergyUse): PeriodKind => (use.hours ? 'hour' : use.months ? 'month' : 'day');
/** An answer's rows by that period. */
const rowsOf = (use: EnergyUse, by: PeriodKind): Row[] | undefined => (by === 'hour' ? use.hours : by === 'month' ? use.months : use.days);

export function Electricity({ ctx }: { ctx: EnergyContext }) {
  const { use } = ctx;
  const by = byOf(use);
  const rows = rowsOf(use, by)!;
  const grid = !!use.grid;
  const estimated = !grid && rows.some((r) => r.estimated_wh > 0);
  const label = t(`energy.per_${by}${estimated ? '_estimated' : ''}`);
  const day = ctx.period === 'day';
  const corrected = useCorrected(use, by);
  const [fixing, setFixing] = useState(false);
  // The same bars until the answer changes, so the chart keeps its cursor while the page draws again.
  const bars = useMemo(() => {
    const f = by === 'hour' && day ? forecastLine(use.forecast) : null;
    const than = thanOf(ctx);
    const theirs = use.compare && rowsOf(use.compare, by);
    const compared = than && theirs ? { name: t('energy.compare_series', { name: t(grid ? 'energy.row_drawn' : 'energy.measured_series'), than }), rows: laidOver(rows, use.from, theirs, use.compare!.from, by) } : undefined;
    const b = electricityBars(rows, by, grid, f ? [f] : [], compared);
    return corrected?.size ? { ...b, notes: rows.map((r) => corrected.get(Date.parse(r.start))) } : b;
  }, [use, corrected]);
  return (
    <div class="stack">
      <Card title={label}>
        <div class="stack-sm">
          {day && <ForecastLine use={use} today={ctx.current} />}
          <Chart bars={bars} from={Date.parse(use.from)} to={Date.parse(use.to)} label={label} decimals={0} file={`energy-${by}s`} />
          {day && mayFix() && (
            <div>
              <Button size="sm" variant="quiet" icon="pencil" class="energy-fix-open" onClick={() => setFixing(true)}>
                {t('efix.open')}
              </Button>
            </div>
          )}
          {fixing && <FixSheet use={use} onClose={() => setFixing(false)} onChanged={ctx.reload} />}
        </div>
      </Card>
      {day && <ProfileCard use={use} today={ctx.current} />}
      {(use.solar || use.battery) && <SunBattery use={use} />}
      {use.co2 && <Co2 ctx={ctx} />}
    </div>
  );
}

const energy = (wh: number) => quantity(wh, 'watt_hour', 0);

/**
 * The morning's solar forecast against what the sun gave ("Forecast this morning: 14.2 kWh, so far 9.8 kWh"), or why there is
 * none, for a home with solar or a forecast device of its own; nothing in a home with neither (no solar part and `no_device`).
 */
function ForecastLine({ use, today }: { use: EnergyUse; today: boolean }) {
  const f = use.forecast;
  if (!f) return null;
  if (f.missing === 'no_device') return use.solar ? <p class="small muted">{t('energy.forecast_no_device')}</p> : null;
  if (f.missing === 'not_taken') return <p class="small muted">{t(today ? 'energy.forecast_not_taken' : 'energy.forecast_not_taken_past')}</p>;
  if (f.missing === 'not_yet') return <p class="small muted">{t('energy.forecast_not_yet', { time: time(instant(dayOf(Date.parse(use.from)), 6 * 60)) })}</p>;
  if (f.wh === undefined) return null;
  const produced = use.solar?.produced_wh;
  const forecast = energy(f.wh);
  if (produced === undefined) return <p class="small">{t(today ? 'energy.forecast_alone' : 'energy.forecast_alone_past', { forecast })}</p>;
  return <p class="small">{t(today ? 'energy.forecast_so_far' : 'energy.forecast_past', { forecast, produced: energy(produced) })}</p>;
}

/** A ratio with its formula in one line under an (i), the line there for a screen reader to reach when shown. */
function Ratio({ label, value, formula }: { label: string; value: number; formula: Key }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  return (
    <div class="stat">
      <span class="stat-label energy-ratio-label">
        {label}
        <IconButton icon="info" size="sm" label={t('energy.how_counted', { name: label })} aria-expanded={open} aria-controls={id} onClick={() => setOpen(!open)} />
      </span>
      <span class="stat-value num">{percent(value * 100)}</span>
      <span class="small muted energy-formula" id={id} hidden={!open}>
        {t(formula)}
      </span>
    </div>
  );
}

/** Figures as a list of names and values, each only where the answer gives it. */
function Figures({ rows }: { rows: [string, string | null | undefined][] }) {
  const shown = rows.filter((r): r is [string, string] => typeof r[1] === 'string');
  if (!shown.length) return null;
  return (
    <dl class="energy-figures">
      {shown.map(([name, value]) => (
        <div key={name}>
          <dt>{name}</dt>
          <dd class="num">{value}</dd>
        </div>
      ))}
    </dl>
  );
}

const wh = (v: number | undefined) => (v === undefined ? null : energy(v));
const level = (v: number | undefined) => (v === undefined ? null : percent(v));

/**
 * "Sun and battery": self-sufficiency, as an inverter app counts it beside it, and self-consumption, each with its formula; the
 * sun's produced, used at home, straight away, charging the battery and returned, and the money it saved, shown beside the
 * costs and never in the net total; the battery's charged, discharged, levels and losses, approximate when so, with their cost.
 */
function SunBattery({ use }: { use: EnergyUse }) {
  const r = use.ratios;
  const s = use.solar;
  const b = use.battery;
  const losses = b?.losses_wh === undefined ? null : [b.losses_approximate ? t('energy.losses_approximate', { energy: energy(b.losses_wh) }) : energy(b.losses_wh), cost(use, b.losses_cost)].filter(Boolean).join(' · ');
  return (
    <Card title={t('energy.sun_battery')}>
      <div class="stack">
        {r && (r.self_sufficiency !== undefined || r.self_sufficiency_gross !== undefined || r.self_consumption !== undefined) && (
          <div class="module-stats energy-ratios">
            {r.self_sufficiency !== undefined && <Ratio label={t('energy.self_sufficiency')} value={r.self_sufficiency} formula="energy.formula_sufficiency" />}
            {r.self_sufficiency_gross !== undefined && <Ratio label={t('energy.self_sufficiency_gross')} value={r.self_sufficiency_gross} formula="energy.formula_gross" />}
            {r.self_consumption !== undefined && <Ratio label={t('energy.self_consumption')} value={r.self_consumption} formula="energy.formula_consumption" />}
          </div>
        )}
        {s && (
          <div class="stack-sm">
            <h3 class="energy-sub">{t('energy.sun')}</h3>
            <Figures
              rows={[
                [t('energy.produced'), energy(s.produced_wh)],
                [t('energy.sun_used'), wh(s.used_wh)],
                [t('energy.sun_direct'), wh(s.direct_wh)],
                [t('energy.sun_to_battery'), wh(s.to_battery_wh)],
                [t('energy.row_returned'), wh(s.returned_wh)],
                [t('energy.saved'), cost(use, s.saved)],
              ]}
            />
            {s.saved !== undefined && use.currency && <p class="small muted">{t('energy.saved_beside')}</p>}
          </div>
        )}
        {b && (
          <div class="stack-sm">
            <h3 class="energy-sub">{t('energy.battery')}</h3>
            <Figures
              rows={[
                [t('energy.charged'), energy(b.charged_wh)],
                [t('energy.discharged'), energy(b.discharged_wh)],
                [t('energy.level_start'), level(b.level_start)],
                [t('energy.level_end'), level(b.level_end)],
                [t('energy.losses'), losses],
              ]}
            />
          </div>
        )}
      </div>
    </Card>
  );
}

/** CO₂ in grams, from 1,000 g in kilograms. */
const co2 = (g: number) => (Math.abs(g) >= 1000 ? quantity(convert(g, 'gram', 'kilogram'), 'kilogram', 1) : quantity(g, 'gram', 0));

export type Band = 'cleaner' | 'middle' | 'dirtier';
const BANDS: Band[] = ['cleaner', 'middle', 'dirtier'];

/**
 * The band of each hour among the period's own hours that have an intensity: the third with the least CO₂ per kWh, the middle
 * third, the third with the most; an hour with the same intensity as another in the same band; all of them the middle when
 * they are all the same; none for an hour with no intensity.
 */
export function cleanerBands(values: (number | null)[]): (Band | null)[] {
  const known = values.filter((v): v is number => typeof v === 'number');
  const same = known.every((v) => v === known[0]);
  return values.map((v) => {
    if (typeof v !== 'number') return null;
    if (same) return 'middle';
    const below = known.filter((x) => x < v).length;
    return BANDS[Math.min(2, Math.floor((3 * below) / known.length))]!;
  });
}

/**
 * The hours of each band as runs of hours one after the other, in words: for a day "00:00–06:00, 13:00–15:00", for a week
 * "Mon 10:00–12:00", or from one day into another "Mon 22:00 to Tue 06:00".
 */
export function bandRuns(hours: { start: number; end: number }[], bands: (Band | null)[], day: boolean): Record<Band, string[]> {
  const out: Record<Band, string[]> = { cleaner: [], middle: [], dirtier: [] };
  const at = (v: number) => `${dayName(v, 'short')} ${time(v)}`;
  const words = (a: number, b: number) => (day ? `${time(a)}–${time(b)}` : dayOf(a) === dayOf(b - 1) ? `${at(a)}–${time(b)}` : t('energy.co2_run', { from: at(a), to: at(b) }));
  for (let i = 0; i < hours.length; i++) {
    const band = bands[i];
    if (!band) continue;
    let j = i;
    while (j + 1 < hours.length && bands[j + 1] === band && hours[j + 1]!.start === hours[j]!.end) j++;
    out[band].push(words(hours[i]!.start, hours[j]!.end));
    i = j;
  }
  return out;
}

/** The part of a device that gives the grid's carbon intensity. */
const intensityPart = (device: string | undefined) => (device === undefined ? undefined : deviceById.value.get(device))?.parts.find((p) => p.capabilities.some((c) => c.capability === 'carbon_intensity'))?.id;

/**
 * "CO₂ from electricity": the period's CO₂ (`co2.g`), beside it the grid's low-carbon share (`grid.low_carbon`) named by its
 * kind where the answer has one, the hours with energy drawn and no intensity, the device it comes from,
 * and for a day or a week the cleaner hours: each of the source's hours that has begun, at its own time in the source's history
 * (`GET /history/samples` at `1h`) cut to the period, coloured by its mean intensity in three bands of the period's own hours,
 * with a list of them for a screen reader. The strip is as wide as the card's box, which is there whenever the card is.
 */
function Co2({ ctx: { use, period } }: { ctx: EnergyContext }) {
  const c = use.co2!;
  const low = use.grid?.low_carbon;
  const source = c.source === undefined ? undefined : deviceById.value.get(c.source);
  const box = useRef<HTMLDivElement>(null);
  const [w, setW] = useState(600);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    setW(el.clientWidth || 600);
    const ro = new ResizeObserver(() => setW(el.clientWidth || 600));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return (
    <Card title={t('energy.co2')}>
      <div class="stack-sm" ref={box}>
        <div class="module-stats">
          <div class="stat">
            <span class="stat-label">{t('energy.co2_period')}</span>
            <span class="stat-value num">{co2(c.g)}</span>
          </div>
          {low && (
            <div class="stat">
              <span class="stat-label">{t(`value.grid_mix.${low.kind}`)}</span>
              <span class="stat-value num">{percent(low.share)}</span>
            </div>
          )}
        </div>
        {c.hours_missing > 0 && <p class="small muted">{t('energy.co2_hours_missing', { count: c.hours_missing })}</p>}
        {source && <p class="small muted">{t('energy.co2_source', { device: source.name })}</p>}
        {(period === 'day' || period === 'week') && <CleanerHours use={use} day={period === 'day'} w={w} />}
      </div>
    </Card>
  );
}

/** The strip as last read (`at`), and whether a read again since failed. */
type Strip = { hours: { start: number; end: number }[]; bands: (Band | null)[]; at: number; failed?: boolean } | 'failed' | null;

/**
 * The source's hours in the period, from its history's points (`[time, mean, min, max]`): each whose hour began before `end` and
 * ends after `from`, at its own time (the history's whole hours, which in a zone whose offset is not whole hours fall between the
 * home's), cut to `from` and `to`, oldest first, with its mean or none.
 */
export function stripHours(points: unknown[][], from: number, to: number, end: number): { start: number; end: number; value: number | null }[] {
  return points
    .filter((p): p is [number, ...unknown[]] => typeof p[0] === 'number' && p[0] < end && p[0] + HOUR > from)
    .sort((a, b) => a[0] - b[0])
    .map((p) => ({ start: Math.max(from, p[0]), end: Math.min(to, p[0] + HOUR), value: typeof p[1] === 'number' ? p[1] : null }));
}

function CleanerHours({ use, day, w }: { use: EnergyUse; day: boolean; w: number }) {
  const device = use.co2!.source;
  const part = intensityPart(device);
  const from = Date.parse(use.from);
  const to = Date.parse(use.to);
  const end = Math.min(to, Date.parse(use.as_of ?? use.to));
  const [strip, setStrip] = useState<Strip>(null);
  useEffect(() => {
    if (!part || device === undefined) return;
    let live = true;
    api.samples({ device, part, capability: 'carbon_intensity', value: 'intensity', from: use.from, to: new Date(end).toISOString(), resolution: '1h' }).then(
      (s) => {
        if (!live) return;
        const hours = stripHours(s.points, from, to, end);
        setStrip({ hours, bands: cleanerBands(hours.map((h) => h.value)), at: Date.now() });
      },
      // A read again that fails keeps the strip shown with when it was read, as the page keeps its figures.
      () => live && setStrip((x) => (x && x !== 'failed' ? { ...x, failed: true } : 'failed')),
    );
    return () => {
      live = false;
    };
  }, [device, part, use.from, end]);
  if (!part || !strip) return null;
  if (strip === 'failed') return <p class="small muted">{t('energy.co2_strip_failed')}</p>;
  if (!strip.bands.some(Boolean)) return null;
  const x = (at: number) => ((at - from) / Math.max(1, to - from)) * w;
  const ticks = timeTicks(from, to, w, { spacing: day ? 90 : 56, least: day ? undefined : 'day' });
  const runs = bandRuns(strip.hours, strip.bands, day);
  const name = (b: Band) => t(`energy.co2_${b}`);
  return (
    <div class="stack-sm co2-strip">
      <h3 class="energy-sub">{t('energy.co2_strip')}</h3>
      {strip.failed && (
        <p class="small muted" role="status">
          {t('energy.as_of', { time: readAt(strip.at) })}
        </p>
      )}
      <p class="small muted">{t('energy.co2_strip_hint')}</p>
      <ul class="chart-legend co2-legend" aria-hidden="true">
        {BANDS.map((b) => (
          <li key={b}>
            <span class={`co2-swatch is-${b}`} />
            {name(b)}
          </li>
        ))}
      </ul>
      <svg width={w} height={36} aria-hidden="true">
        {strip.hours.map((h, i) => {
          const band = strip.bands[i];
          return band ? <rect key={h.start} class={`co2-hour is-${band}`} x={x(h.start)} y={0} width={Math.max(1, x(h.end) - x(h.start) - (day ? 1 : 0))} height={20} /> : null;
        })}
        {ticks.map((v) => (
          <text key={v.at} x={tickX(x(v.at), v.label, w)} y={33} class="co2-tick" text-anchor="middle">
            {v.label}
          </text>
        ))}
      </svg>
      <ul class="visually-hidden" aria-label={t('energy.co2_strip')}>
        {BANDS.filter((b) => runs[b].length).map((b) => (
          <li key={b}>{t('energy.co2_band_hours', { band: name(b), hours: list(runs[b]) })}</li>
        ))}
      </ul>
    </div>
  );
}
