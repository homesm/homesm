// A chart of our own, in SVG: a line for a measured value (with the band
// between minimum and maximum when the core sends statistics), a band for on
// and off, and bars, each over its own period (an hour, a day, a month), one
// series or several stacked above and below zero (amounts charged or returned
// drawn under the zero line), an estimate hatched, or as areas (a day's power
// in 5-minute slots), with lines over them over periods of their own (the
// home's use dashed, a forecast faint, an estimate as a hatched band; over
// bars a short mark across each), several with a legend above them, energy
// series in the flow picture's colours. A total's statistics are
// bars. It is drawn at the size it is shown; the value axis names its unit,
// the time axis stands at the home's clock (chartKit.ts); a pointer or the
// arrow keys show every series' value at a moment, "Show as a table" gives
// the same values as a table, and "Save as CSV" the table's rows as a file
// (kit/csv.ts, loaded when first asked for), each value a number in the unit
// its heading names; on a wall panel, no file.
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import type { Series } from '../api/types';
import type { Cell, Heading } from '../kit/csv';
import { Button } from '../kit/kit';
import { panel } from '../state/panel';
import { toast } from '../state/toasts';
import { DASH, convert, dateTime, displayUnit, list, num, quantity, unitSymbol } from '../text/format';
import { t } from '../text/t';
import type { EnergyTone } from '../energy/tones';
import { DAY, type PeriodKind, axisSymbol, axisUnit, periodEnd, periodText, stack, tickX, timeTicks, valueTicks } from './chartKit';
import '../energy/colors.css';
import './chart.css';

type Tone = 1 | 2 | 3 | 4 | EnergyTone;

/** Bars by period: each series one value per period, drawn stacked in the order given. */
export interface Bars {
  unit?: string;
  /** Each period's start and end, in milliseconds, oldest first. */
  periods: { start: number; end: number }[];
  /**
   * Each with its name (the legend, the readout, the table) and its colour: a
   * colour of the flow picture (`sun`, `grid`…, energy/colors.css), so an
   * energy series is the colour it is in the picture, or `--chart-1` to
   * `--chart-4`, else by its place. `below`: amounts drawn under the zero
   * line (energy charged or returned), read out and listed as they are;
   * `hatched`: drawn hatched in its colour (an estimate); `say`: its value in
   * words for the readout (a signed power: "1.2 kW returned").
   */
  series: { name: string; values: (number | null)[]; tone?: Tone; below?: boolean; hatched?: boolean; say?: (v: number) => string }[];
  /** Drawn as areas in place of bars: each period's value flat over it, the periods one after the other joined (a day's power in 5-minute slots). */
  areas?: boolean;
  /** Over the bars or the areas, never stacked with them, each over periods of its own: an hour's forecast over 5-minute slots. */
  lines?: ChartLine[];
  /** Words for a period beyond its values, by its place (an hour corrected by hand: "Corrected on 3 Dec by Amy"): said after its values in the readout, and in the table's last column. */
  notes?: (string | undefined)[];
}

/**
 * A line over a chart: `dashed`, a value of its own (the home's use); `faint`, what was expected (a forecast); `band`, a hatched
 * band from zero up to its value (the estimated share of the home's use). Over areas a line runs flat over each of its periods,
 * joined; over bars each period is a short mark across its bar.
 */
export interface ChartLine {
  name: string;
  steps: { start: number; end: number; value: number | null }[];
  tone?: Tone;
  look: 'dashed' | 'faint' | 'band';
}

const toneOf = (s: { tone?: Tone }, i: number) => s.tone ?? (i % 4) + 1;
/** A line's value over a period: its step that holds the period's middle. */
const lineAt = (l: ChartLine, p: { start: number; end: number }) => {
  const mid = (p.start + p.end) / 2;
  return l.steps.find((x) => x.start <= mid && mid < x.end)?.value ?? null;
};
/** Where a series' values stand: below zero for one drawn under the zero line. */
const drawnAt = (s: Bars['series'][number]) => (s.below ? s.values.map((v) => (typeof v === 'number' ? -v : v)) : s.values);

interface Props {
  /** A value's history as `/history/samples` gives it. */
  series?: Series;
  /** Or bars by period, in place of a history. */
  bars?: Bars;
  from: number;
  to: number;
  label: string;
  /** Words for true and false, for a band. */
  words?: [string, string];
  decimals?: number;
  /** How each value is written, in place of its unit with `decimals`: the Gas and Water tabs write litres as their figures do. */
  format?: (v: number) => string;
  /** Moments to mark with a line, such as the day a device was replaced: a short label on the chart, the whole text below it. */
  marks?: { at: number; label: string; text: string }[];
  /** What the file "Save as CSV" makes is named by, before its period: `energy-hours` (`energy-hours-2026-11-28.csv`); else the label. */
  file?: string;
  /** What "Show as a table" and "Save as CSV" give in place of what is drawn: a day's power by the hour, from the hours' own figures. */
  asTable?: Bars;
}

const H = 190;
const PAD = { l: 44, r: 8, t: 20, b: 24 };
/** How long a statistics row of each resolution lasts. */
const STEP: Record<string, number> = { '5m': 300e3, '1h': 3600e3 };
/** The rows the table shows at most: the latest. */
const TABLE_ROWS = 1000;

type Point = (number | boolean | null)[];

export function Chart({ series, bars: given, from, to, label, words, decimals = 1, format, marks, file, asTable }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const [w, setW] = useState(600);
  const [cursor, setCursor] = useState<number | null>(null);
  const [table, setTable] = useState(false);
  const tableId = useId();
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    setW(el.clientWidth || 600);
    const ro = new ResizeObserver(() => setW(el.clientWidth || 600));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const pts = (series?.points ?? []).filter((p) => typeof p[0] === 'number') as Point[];
  const isBool = !given && pts.some((p) => typeof p[1] === 'boolean');
  const isStats = !given && series?.resolution !== 'raw' && pts.some((p) => p.length >= 4);
  const isTotal = !given && !!series && series.resolution !== 'raw' && !isStats && pts.length > 0;
  // A total's statistics are bars, each over its own period.
  const bars: Bars | null = useMemo(() => {
    if (given) return given;
    if (!isTotal || !series) return null;
    const step = STEP[series.resolution ?? ''] ?? STEP['1h']!;
    return {
      unit: series.unit,
      periods: pts.map((p) => ({ start: p[0] as number, end: (p[0] as number) + step })),
      series: [{ name: label, values: pts.map((p) => (typeof p[1] === 'number' ? p[1] : null)) }],
    };
  }, [given, series, isTotal, label]);
  const unit = bars ? bars.unit : series?.unit;
  const stacked = useMemo(() => {
    if (!bars) return null;
    const st = stack(bars.series.map((s) => ({ values: drawnAt(s) })), bars.periods.length);
    // The lines' values within the range too: a band from zero.
    for (const l of bars.lines ?? []) for (const x of l.steps) if (typeof x.value === 'number') ((st.min = Math.min(st.min, x.value)), (st.max = Math.max(st.max, x.value)));
    return st;
  }, [bars]);
  const lines = bars?.lines ?? [];

  // The time shown: a bar's whole period always, so a period still running is never cut.
  let lo = from;
  let hi = to;
  for (const p of bars?.periods ?? []) {
    lo = Math.min(lo, p.start);
    hi = Math.max(hi, p.end);
  }
  const iw = Math.max(10, w - PAD.l - PAD.r);
  const ih = H - PAD.t - PAD.b;
  const x = (tm: number) => PAD.l + ((tm - lo) / Math.max(1, hi - lo)) * iw;

  const empty = bars ? !bars.series.some((s) => s.values.some((v) => typeof v === 'number')) && !lines.some((l) => l.steps.some((x) => typeof x.value === 'number')) : !pts.some((p) => p[1] !== null && p[1] !== undefined);
  const { min, max, top } = useMemo(() => {
    if (stacked) {
      let a = stacked.min;
      let b = stacked.max;
      const top = Math.max(-a, b);
      if (a === b) b = 1;
      const pad = (b - a) * 0.08;
      return { min: a < 0 ? a - pad : a, max: b > 0 ? b + pad : b, top };
    }
    let a = Infinity;
    let b = -Infinity;
    for (const p of pts) {
      for (const v of isStats ? p.slice(1, 4) : [p[1]]) {
        if (typeof v === 'number') {
          a = Math.min(a, v);
          b = Math.max(b, v);
        }
      }
    }
    const top = Math.max(Math.abs(a), Math.abs(b));
    if (a === b) {
      a -= 1;
      b += 1;
    }
    const pad = (b - a) * 0.08;
    return { min: a - pad, max: b + pad, top };
  }, [series, stacked, isStats]);
  const y = (v: number) => PAD.t + ih - ((v - min) / (max - min)) * ih;
  const fmt = (v: number) => (format ? format(v) : unit ? quantity(v, unit, decimals) : num(v, decimals));
  const shown = axisUnit(unit, top);
  const symbol = axisSymbol(shown);
  const yt = isBool || empty ? [] : valueTicks(min, max, unit, shown);
  // Day and month bars name each day or month under its middle, those with no bar too, and none past the end;
  // anything else names the moment a tick stands at.
  const first = bars?.periods[0];
  const long: PeriodKind | null = first && first.end - first.start >= 27 * DAY ? 'month' : first && first.end - first.start >= DAY - 3600e3 ? 'day' : null;
  const xt = timeTicks(lo, hi, iw, { spacing: long ? 56 : 90, least: long ?? undefined }).flatMap((v) => {
    if (!long) return [{ ...v, x: x(v.at) }];
    const end = periodEnd(v.at, long);
    return end <= hi ? [{ ...v, x: (x(v.at) + x(end)) / 2 }] : [];
  });

  let body;
  if (bars && stacked && bars.areas) {
    body = (
      <g>
        {bars.series.map((s, si) => {
          const d = areaPath(bars.periods, stacked.segments[si]!, x, y);
          return d && <path key={si} d={d} class={`chart-area tone-${toneOf(s, si)}${s.hatched ? ' is-hatched' : ''}`} fill={s.hatched ? `url(#${tableId}-h${si})` : undefined} />;
        })}
        {!empty && <line class="chart-zero" x1={PAD.l} x2={PAD.l + iw} y1={y(0)} y2={y(0)} />}
      </g>
    );
  } else if (bars && stacked) {
    body = (
      <g>
        {bars.series.map((s, si) =>
          stacked.segments[si]!.map((seg, i) => {
            if (!seg) return null;
            const p = bars.periods[i]!;
            const x0 = x(p.start);
            const x1 = x(p.end);
            const bw = Math.max(1, (x1 - x0) * 0.7);
            return (
              <rect
                key={`${si}-${p.start}`}
                class={`chart-bar tone-${toneOf(s, si)}${s.hatched ? ' is-hatched' : ''}`}
                fill={s.hatched ? `url(#${tableId}-h${si})` : undefined}
                x={(x0 + x1) / 2 - bw / 2}
                y={y(seg[1])}
                width={bw}
                height={Math.max(0.5, y(seg[0]) - y(seg[1]))}
                rx="1"
              />
            );
          }),
        )}
        {!empty && <line class="chart-zero" x1={PAD.l} x2={PAD.l + iw} y1={y(0)} y2={y(0)} />}
      </g>
    );
  } else if (isBool) {
    // A band: filled where the value was true, until the next reading.
    const segs: [number, number][] = [];
    for (let i = 0; i < pts.length; i++) {
      const p = pts[i]!;
      if (p[1] !== true) continue;
      const end = (pts[i + 1]?.[0] as number | undefined) ?? to;
      segs.push([p[0] as number, end]);
    }
    body = (
      <g>
        <rect x={PAD.l} y={PAD.t + ih * 0.25} width={iw} height={ih * 0.5} class="chart-rail" rx="4" />
        {segs.map(([a, b]) => (
          <rect key={a} x={x(Math.max(a, from))} y={PAD.t + ih * 0.25} width={Math.max(1.5, x(Math.min(b, to)) - x(Math.max(a, from)))} height={ih * 0.5} class="chart-band" rx="2" />
        ))}
      </g>
    );
  } else {
    let d = '';
    let band = '';
    let started = false;
    for (const p of pts) {
      const v = p[1];
      if (typeof v !== 'number') {
        started = false;
        continue;
      }
      d += `${started ? 'L' : 'M'}${x(p[0] as number).toFixed(1)} ${y(v).toFixed(1)}`;
      started = true;
    }
    if (isStats) {
      const lo = pts.filter((p) => typeof p[2] === 'number');
      if (lo.length > 1) {
        band = lo.map((p, i) => `${i ? 'L' : 'M'}${x(p[0] as number).toFixed(1)} ${y(p[3] as number).toFixed(1)}`).join('');
        band += [...lo].reverse().map((p) => `L${x(p[0] as number).toFixed(1)} ${y(p[2] as number).toFixed(1)}`).join('') + 'Z';
      }
    }
    body = (
      <g>
        {band && <path d={band} class="chart-range" />}
        <path d={d} class="chart-line" />
      </g>
    );
  }

  // The lines over them: over areas flat over each of their periods and joined, over bars a mark across each bar.
  const over =
    bars &&
    lines.map((l, li) => {
      const cls = `chart-over tone-${toneOf(l, li)} is-${l.look}`;
      if (l.look === 'band') {
        const d = areaPath(
          l.steps,
          l.steps.map((v) => (typeof v.value === 'number' && v.value !== 0 ? (v.value > 0 ? [0, v.value] : [v.value, 0]) : null)),
          x,
          y,
        );
        return d && <path key={li} d={d} class={`${cls} is-hatched`} fill={`url(#${tableId}-l${li})`} />;
      }
      if (bars.areas) return <path key={li} d={stepPath(l.steps, x, y)} class={cls} />;
      return (
        <g key={li} class={cls}>
          {l.steps.map((v) => {
            if (typeof v.value !== 'number') return null;
            const x0 = x(v.start);
            const x1 = x(v.end);
            const bw = Math.max(1, (x1 - x0) * 0.7);
            return <line key={v.start} x1={(x0 + x1) / 2 - bw / 2} x2={(x0 + x1) / 2 + bw / 2} y1={y(v.value)} y2={y(v.value)} />;
          })}
        </g>
      );
    });
  const hatches = bars ? [...bars.series.map((s, si) => (s.hatched ? { id: `${tableId}-h${si}`, tone: toneOf(s, si) } : null)), ...lines.map((l, li) => (l.look === 'band' ? { id: `${tableId}-l${li}`, tone: toneOf(l, li) } : null))].filter((h): h is { id: string; tone: Tone } => !!h) : [];

  const count = bars ? bars.periods.length : pts.length;
  const listed = asTable ?? bars;
  const tabled = () => tableOf(listed, pts, { isBool, isStats, word, step: STEP[series?.resolution ?? ''] });
  const near = (tm: number) => {
    if (bars) {
      const inside = bars.periods.findIndex((p) => tm >= p.start && tm < p.end);
      if (inside >= 0) return inside;
    }
    let best = -1;
    let bd = Infinity;
    for (let i = 0; i < count; i++) {
      const at = bars ? (bars.periods[i]!.start + bars.periods[i]!.end) / 2 : (pts[i]![0] as number);
      const dd = Math.abs(at - tm);
      if (dd < bd) {
        bd = dd;
        best = i;
      }
    }
    return best;
  };
  const word = (v: Point[number] | undefined) => (typeof v === 'boolean' ? ((v ? words?.[0] : words?.[1]) ?? String(v)) : typeof v === 'number' ? fmt(v) : t('value.none'));
  let readout = '';
  let cx: number | null = null;
  let dot: number | null = null;
  if (cursor !== null && bars?.periods[cursor]) {
    const p = bars.periods[cursor]!;
    cx = (x(p.start) + x(p.end)) / 2;
    const many = bars.series.length + lines.length > 1;
    const values = [
      ...bars.series.map((s) => ({ name: s.name, v: s.values[cursor], say: s.say })),
      ...lines.map((l) => ({ name: l.name, v: lineAt(l, p), say: undefined })),
    ].flatMap(({ name, v, say }) => {
      if (typeof v !== 'number') return [];
      const value = say ? say(v) : fmt(v);
      return [many ? t('chart.series_value', { name, value }) : value];
    });
    const note = bars.notes?.[cursor];
    readout = `${periodText(p.start, p.end)}: ${values.length ? list(values) : t('value.none')}${note ? ` · ${note}` : ''}`;
  } else if (cursor !== null && pts[cursor]) {
    const p = pts[cursor]!;
    cx = x(p[0] as number);
    if (!isBool && typeof p[1] === 'number') dot = y(p[1]);
    readout = `${dateTime(p[0] as number)}: ${word(p[1])}`;
  }

  useEffect(() => setCursor(null), [series, given]);
  const shownMarks = (marks ?? []).filter((m) => m.at >= from && m.at <= to);

  return (
    <div class="chart" ref={box}>
      {bars && bars.series.length + lines.length > 1 && (
        <ul class="chart-legend">
          {bars.series.map((s, si) => (
            <li key={si}>
              <span class={`chart-swatch tone-${toneOf(s, si)}${s.hatched ? ' is-hatched' : ''}`} aria-hidden="true" />
              {s.name}
            </li>
          ))}
          {lines.map((l, li) => (
            <li key={`l${li}`}>
              <span class={`chart-swatch tone-${toneOf(l, li)} ${l.look === 'band' ? 'is-hatched' : `is-line is-${l.look}`}`} aria-hidden="true" />
              {l.name}
            </li>
          ))}
        </ul>
      )}
      <svg
        width={w}
        height={H}
        role="img"
        aria-label={label}
        tabIndex={0}
        onPointerMove={(e) => {
          const r = (e.currentTarget as SVGElement).getBoundingClientRect();
          const tm = lo + ((e.clientX - r.left - PAD.l) / iw) * (hi - lo);
          setCursor(near(tm));
        }}
        onPointerLeave={() => setCursor(null)}
        onKeyDown={(e) => {
          if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
            e.preventDefault();
            // The first press reads the last period with a value in any series or line itself (a day's power stops at now; a
            // faint line, a forecast, runs on past it with what is expected, and is no value yet); each next moves from there.
            const last = bars
              ? Math.max(
                  -1,
                  ...bars.series.map((s) => s.values.findLastIndex((v) => typeof v === 'number')),
                  ...lines.filter((l) => l.look !== 'faint').map((l) => bars.periods.findLastIndex((p) => typeof lineAt(l, p) === 'number')),
                )
              : -1;
            if (cursor === null) setCursor(last >= 0 ? last : count - 1);
            else setCursor(Math.max(0, Math.min(count - 1, cursor + (e.key === 'ArrowLeft' ? -1 : 1))));
          }
        }}
      >
        {symbol && yt.length > 0 && (
          <text x={PAD.l - 6} y={PAD.t - 8} class="chart-tick chart-unit" text-anchor="end">
            {symbol}
          </text>
        )}
        {yt.map((v) => (
          <g key={v.at}>
            <line x1={PAD.l} x2={PAD.l + iw} y1={y(v.at)} y2={y(v.at)} class="chart-grid" />
            <text x={PAD.l - 6} y={y(v.at) + 4} class="chart-tick" text-anchor="end">
              {v.label}
            </text>
          </g>
        ))}
        {xt.map((v) => (
          <text key={v.at} x={tickX(v.x, v.label, w)} y={H - 6} class="chart-tick" text-anchor="middle">
            {v.label}
          </text>
        ))}
        {hatches.length > 0 && (
          <defs>
            {hatches.map((h) => (
              // A hatched series' or band's stripes in its colour, the pattern under its colour's class so they take it.
              <pattern key={h.id} id={h.id} class={`chart-hatch tone-${h.tone}`} width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
                <rect width="6" height="6" class="chart-hatch-ground" />
                <rect width="2.5" height="6" class="chart-hatch-stripe" />
              </pattern>
            ))}
          </defs>
        )}
        {body}
        {over}
        {shownMarks.map((m) => (
          <g key={m.at} class="chart-mark">
            <title>{m.text}</title>
            <line x1={x(m.at)} x2={x(m.at)} y1={PAD.t} y2={PAD.t + ih} />
            <text x={x(m.at) > PAD.l + iw - 70 ? x(m.at) - 4 : x(m.at) + 4} y={PAD.t + 10} text-anchor={x(m.at) > PAD.l + iw - 70 ? 'end' : 'start'}>
              {m.label}
            </text>
          </g>
        ))}
        {cx !== null && (
          <g>
            <line x1={cx} x2={cx} y1={PAD.t} y2={PAD.t + ih} class="chart-cursor" />
            {dot !== null && <circle cx={cx} cy={dot} r="4" class="chart-dot" />}
          </g>
        )}
      </svg>
      <p class="chart-readout num" aria-live="polite">
        {readout || (!empty ? ' ' : t('history.no_data'))}
      </p>
      {shownMarks.map((m) => (
        <p class="chart-mark-text muted small" key={m.at}>
          {m.text}
        </p>
      ))}
      {!empty && (
        <>
          <div class="chart-actions">
            <Button variant="quiet" size="sm" class="chart-table-toggle" aria-expanded={table} aria-controls={tableId} onClick={() => setTable(!table)}>
              {t(table ? 'chart.hide_table' : 'chart.show_table')}
            </Button>
            {!panel.value && (
              <Button
                variant="quiet"
                size="sm"
                class="chart-csv"
                onClick={() =>
                  void import('../kit/csv')
                    .then((c) => c.saveCsv(file ?? label, from, to, csvOf(tabled(), isBool ? undefined : listed ? listed.unit : unit)))
                    .catch(() => toast({ tone: 'warn', text: t('app.part_failed') }))
                }
              >
                {t('chart.save_csv')}
              </Button>
            )}
          </div>
          {table && <ChartTable id={tableId} label={label} fmt={asTable ? (v) => (asTable.unit ? quantity(v, asTable.unit, decimals) : num(v, decimals)) : fmt} {...tabled()} />}
        </>
      )}
    </div>
  );
}

/**
 * The outline of a series drawn as areas, or of a band: each period with something (its from and to, `segs`) flat over the
 * period, the periods one after the other joined in one shape while they meet and stand on the same side of zero.
 */
function areaPath(periods: { start: number; end: number }[], segs: ([number, number] | null)[], x: (v: number) => number, y: (v: number) => number): string {
  let d = '';
  let run: number[] = [];
  const close = () => {
    if (!run.length) return;
    const top = run.map((i) => `L${x(periods[i]!.start).toFixed(1)} ${y(segs[i]![1]).toFixed(1)}L${x(periods[i]!.end).toFixed(1)} ${y(segs[i]![1]).toFixed(1)}`).join('');
    const bottom = [...run].reverse().map((i) => `L${x(periods[i]!.end).toFixed(1)} ${y(segs[i]![0]).toFixed(1)}L${x(periods[i]!.start).toFixed(1)} ${y(segs[i]![0]).toFixed(1)}`).join('');
    d += `M${top.slice(1)}${bottom}Z`;
    run = [];
  };
  const side = (i: number) => (segs[i]![1] > 0 ? 1 : -1);
  periods.forEach((p, i) => {
    if (!segs[i]) return close();
    const last = run[run.length - 1];
    if (last !== undefined && (periods[last]!.end !== p.start || side(last) !== side(i))) close();
    run.push(i);
  });
  close();
  return d;
}

/** A line flat over each of its periods with a value, joined to the next one where they meet. */
function stepPath(steps: ChartLine['steps'], x: (v: number) => number, y: (v: number) => number): string {
  let d = '';
  let at: number | null = null;
  for (const v of steps) {
    if (typeof v.value !== 'number') {
      at = null;
      continue;
    }
    const yy = y(v.value).toFixed(1);
    d += `${at === v.start ? 'L' : 'M'}${x(v.start).toFixed(1)} ${yy}L${x(v.end).toFixed(1)} ${yy}`;
    at = v.end;
  }
  return d;
}

/** A cell of the table past its first: a number in the series' unit, a word (on, off), or nothing. */
type Value = number | string | null;
/** The table: its headings (one of words with no unit, the notes'), and a row per period or moment, its words first. */
interface Table {
  head: (string | Heading)[];
  rows: [string, ...Value[]][];
}

/** The chart's values as rows: a period or moment in words, then each series' value. */
function tableOf(bars: Bars | null, pts: Point[], o: { isBool: boolean; isStats: boolean; word: (v: Point[number] | undefined) => string; step?: number }): Table {
  const value = (v: Point[number] | undefined): Value => (typeof v === 'number' ? v : null);
  if (bars) {
    const lines = bars.lines ?? [];
    const notes = bars.notes?.some(Boolean) ? bars.notes : undefined;
    return {
      head: [t('chart.when'), ...bars.series.map((s) => s.name), ...lines.map((l) => l.name), ...(notes ? [{ text: t('chart.note') }] : [])],
      rows: bars.periods.map((p, i) => [periodText(p.start, p.end), ...bars.series.map((s) => value(s.values[i])), ...lines.map((l) => value(lineAt(l, p))), ...(notes ? [notes[i] ?? null] : [])]),
    };
  }
  const when = (p: Point) => (o.step ? periodText(p[0] as number, (p[0] as number) + o.step) : dateTime(p[0] as number));
  if (o.isStats) return { head: [t('chart.when'), t('chart.mean'), t('chart.min'), t('chart.max')], rows: pts.map((p) => [when(p), value(p[1]), value(p[2]), value(p[3])]) };
  return { head: [t('chart.when'), t('chart.value')], rows: pts.map((p) => [when(p), o.isBool ? o.word(p[1]) : value(p[1])]) };
}

/**
 * "Save as CSV": the rows the table shows, its words first as it writes them (the home's zone), then each value as a
 * number in the unit its heading names, the home's temperature unit or the series' own (Wh, not kWh); a word as it is.
 */
function csvOf({ head, rows }: Table, unit: string | undefined): Cell[][] {
  const shown = unit && displayUnit(unit);
  const symbol = shown ? unitSymbol(shown) : '';
  return [
    [head[0], ...head.slice(1).map((h) => (typeof h === 'string' ? { text: h, unit: symbol } : h))],
    ...rows.slice(-TABLE_ROWS).map(([when, ...values]) => [when, ...values.map((v) => (typeof v === 'number' && unit && shown ? convert(v, unit, shown) : v))]),
  ];
}

/** "Show as a table": the same values, the latest 1,000 at most, oldest first. */
function ChartTable({ id, label, head, rows, fmt }: Table & { id: string; label: string; fmt: (v: number) => string }) {
  const shown = rows.slice(-TABLE_ROWS);
  return (
    <div class="chart-table-wrap" id={id}>
      {shown.length < rows.length && <p class="small muted">{t('chart.table_cut', { shown: num(shown.length), all: num(rows.length) })}</p>}
      <table class="chart-table">
        <caption class="visually-hidden">{label}</caption>
        <thead>
          <tr>
            {head.map((h, i) => (
              <th scope="col" key={i}>
                {typeof h === 'string' ? h : h.text}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {shown.map((r, i) => (
            <tr key={i}>
              {r.map((c, j) =>
                j === 0 ? (
                  <th scope="row" key={j}>
                    {c}
                  </th>
                ) : (
                  <td key={j} class={typeof head[j] === 'string' ? 'num' : undefined}>
                    {typeof c === 'number' ? fmt(c) : (c ?? DASH)}
                  </td>
                ),
              )}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
