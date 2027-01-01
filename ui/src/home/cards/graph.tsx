// A value with its history and a gauge, in SVG of our own. The graph reads
// the period once from the history and then follows the live value, so it
// moves on as readings arrive without asking again. A graph of several
// values (up to 4, of one quantity) draws a line each on one scale, in
// colours of their own, each named with its value now under it.
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { api } from '../../api/client';
import type { CardSeries, Device, Part, Series } from '../../api/types';
import { limitsOf, qualityText, valueDef, valueText } from '../../controls/values';
import { reading } from '../../state/live';
import { cx } from '../../kit/kit';
import { DASH, list, quantity } from '../../text/format';
import { partName, valueName } from '../../text/names';
import { t } from '../../text/t';
import { capIcon, trusted } from '../model';
import { Frame, Gone, partFor, type CardProps } from './frame';

const PERIOD_MS = { PT6H: 6 * 3600e3, PT12H: 12 * 3600e3, P1D: 86400e3, P3D: 3 * 86400e3, P7D: 7 * 86400e3 } as const;
type Period = keyof typeof PERIOD_MS;
/** Raw readings for a day at most; statistics further back, so a week is 168 points. */
const RESOLUTION: Record<Period, 'raw' | '5m' | '1h'> = { PT6H: 'raw', PT12H: 'raw', P1D: 'raw', P3D: '5m', P7D: '1h' };

/** Draws at the width it is shown. */
function useWidth(fallback: number) {
  const box = useRef<HTMLDivElement>(null);
  const [w, setW] = useState(fallback);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    setW(el.clientWidth || fallback);
    const ro = new ResizeObserver(() => setW(el.clientWidth || fallback));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [box, w] as const;
}

type Point = [number, number | boolean | null];

/** Lines (or, for one value that switches, a band) over a period. */
function Spark({ lines, from, to, height, label }: { lines: Point[][]; from: number; to: number; height: number; label: string }) {
  const [box, w] = useWidth(240);
  const x = (tm: number) => ((tm - from) / Math.max(1, to - from)) * w;
  const points = lines[0] ?? [];
  const bools = lines.length === 1 && points.some((p) => typeof p[1] === 'boolean');
  let body;
  if (bools) {
    const segs: [number, number][] = [];
    points.forEach((p, i) => {
      if (p[1] === true) segs.push([p[0], points[i + 1]?.[0] ?? to]);
    });
    body = (
      <g>
        <rect x={0} y={height * 0.3} width={w} height={height * 0.4} rx="3" class="card-spark-rail" />
        {segs.map(([a, b]) => (
          <rect key={a} x={x(Math.max(a, from))} y={height * 0.3} width={Math.max(1.5, x(Math.min(b, to)) - x(Math.max(a, from)))} height={height * 0.4} rx="2" class="card-spark-band" />
        ))}
      </g>
    );
  } else {
    const nums = lines.map((l) => l.filter((p): p is [number, number] => typeof p[1] === 'number' && p[0] >= from));
    const all = nums.flat();
    let lo = Math.min(...all.map((p) => p[1]));
    let hi = Math.max(...all.map((p) => p[1]));
    if (!Number.isFinite(lo)) return <div class="card-graph-empty muted small">{t('history.no_data')}</div>;
    if (lo === hi) {
      lo -= 1;
      hi += 1;
    }
    const pad = (hi - lo) * 0.1;
    const y = (v: number) => height - 2 - ((v - lo + pad) / (hi - lo + 2 * pad)) * (height - 4);
    body = (
      <g>
        {nums.map((n, k) => {
          const d = n.map((p, i) => `${i ? 'L' : 'M'}${x(p[0]).toFixed(1)} ${y(p[1]).toFixed(1)}`).join('');
          const area = lines.length === 1 && n.length > 1 ? `${d}L${x(n[n.length - 1]![0]).toFixed(1)} ${height}L${x(n[0]![0]).toFixed(1)} ${height}Z` : '';
          return (
            <g key={k}>
              {area && <path d={area} class="card-spark-area" />}
              <path d={d} class={cx('card-spark-line', k > 0 && `is-line-${k + 1}`)} />
            </g>
          );
        })}
      </g>
    );
  }
  return (
    <div class="card-graph" ref={box}>
      <svg width={w} height={height} role="img" aria-label={label}>
        {body}
      </svg>
    </div>
  );
}

/** A value a graph draws: its device, part and value. */
type Line = { device: Device; part: Part; capability: string; value: string };

/** Reads a value's history once for a period, then keeps it. */
function useHistory(l: Line | undefined, period: Period) {
  const [series, setSeries] = useState<Series | null>(null);
  const [failed, setFailed] = useState(false);
  const [since, setSince] = useState(0);
  const device = l?.device.id;
  const part = l?.part.id;
  const capability = l?.capability ?? '';
  const value = l?.value ?? '';
  useEffect(() => {
    if (!device || !part) return;
    let gone = false;
    const now = Date.now();
    setFailed(false);
    const res = valueDef(capability, value)?.type === 'boolean' ? 'raw' : RESOLUTION[period];
    api.samples({ device, part, capability, value, from: new Date(now - PERIOD_MS[period]).toISOString(), resolution: res }).then(
      (s) => {
        if (gone) return;
        setSeries(s);
        setSince(now);
      },
      () => !gone && setFailed(true),
    );
    return () => {
      gone = true;
    };
  }, [device, part, capability, value, period]);
  return { series, failed, since };
}

/** The history up to when it was read, then the live value. */
function pointsOf(l: Line, series: Series | null): { points: Point[]; at: number } {
  const r = reading(l.device.id, l.part.id, l.capability, l.value).value;
  const points: Point[] = (series?.points ?? []).map((x) => [x[0] as number, (x[1] ?? null) as number | boolean | null]);
  const at = r ? Date.parse(r.at) : 0;
  if (trusted(r) && typeof r!.data !== 'object' && at > (points[points.length - 1]?.[0] ?? 0)) points.push([at, r!.data as number | boolean]);
  return { points, at };
}

/** The values of a graph besides its first that can be drawn with it: numbers of its unit, their devices still there. */
export function moreLines(first: Line, more: CardSeries[] | undefined): Line[] {
  const unit = valueDef(first.capability, first.value)?.unit;
  const out: Line[] = [];
  for (const m of more ?? []) {
    const p = partFor({ type: 'graph', device: m.device, part: m.part, options: { capability: m.capability, value: m.value } });
    const def = valueDef(m.capability, m.value);
    if (!p || p.part.id !== m.part || !def || def.type === 'boolean' || def.unit !== unit) continue;
    out.push({ ...p, capability: m.capability, value: m.value });
  }
  return out;
}

export function GraphCard({ card, size }: CardProps<'graph'>) {
  const p = partFor(card);
  const { capability, value } = card.options;
  const period: Period = card.options.period ?? 'P1D';
  const first: Line | undefined = p ? { ...p, capability, value } : undefined;
  const more = first ? moreLines(first, card.options.more) : [];
  // One reading of the history per value, at most four: the hooks are always called.
  const h = [useHistory(first, period), useHistory(more[0], period), useHistory(more[1], period), useHistory(more[2], period)];
  if (!p || !first) return <Gone name={card.name} />;
  const lines = [first, ...more];
  const drawn = lines.map((l, i) => pointsOf(l, h[i]!.series));
  const r = reading(p.device.id, p.part.id, capability, value).value;
  const ok = trusted(r);
  const to = Math.max(...h.map((x) => x.since), ...drawn.map((x) => x.at), Date.now() - 1000);
  const from = to - PERIOD_MS[period];
  const what = valueName(capability, value);
  const name = card.name || (more.length ? what : `${partName(p.device, p.part)} · ${what}`);
  const nowText = (l: Line) => {
    const lr = reading(l.device.id, l.part.id, l.capability, l.value).value;
    return trusted(lr) ? valueText(l.capability, l.value, lr!.data) : (qualityText(lr, l.device) ?? DASH);
  };
  const height = size === 'large' || size === 'full' ? 150 : size === 'small' ? 36 : 56;
  const loaded = h.slice(0, lines.length).every((x) => x.series || x.failed);
  const label = more.length
    ? t('cards.graph_label_many', { value: what, names: list(lines.map((l) => partName(l.device, l.part))), period: t(`cards.period_${period}`) })
    : t('cards.graph_label', { value: what, name: partName(p.device, p.part), period: t(`cards.period_${period}`) });
  return (
    <Frame icon={capIcon(capability)} name={name} state={more.length ? undefined : ok ? valueText(capability, value, r!.data) : (qualityText(r, p.device) ?? DASH)} href={`/device/${p.device.id}`} tone={!ok && !more.length && 'is-off'} class="card-graph-card">
      <div class="card-body">
        {h[0]!.failed ? (
          <p class="muted small">{t('cards.history_failed')}</p>
        ) : loaded ? (
          <Spark lines={drawn.map((x) => x.points)} from={from} to={to} height={height} label={label} />
        ) : (
          <div class="card-graph-empty" style={{ blockSize: `${height}px` }} aria-busy="true" />
        )}
        {more.length > 0 && (
          <ul class="card-graph-keys small">
            {lines.map((l, i) => (
              <li key={`${l.device.id}/${l.part.id}`} class={cx('card-graph-key', `is-line-${i + 1}`)}>
                <span class="card-graph-dot" aria-hidden="true" />
                <span class="grow">{partName(l.device, l.part)}</span>
                <span class="num">{nowText(l)}</span>
              </li>
            ))}
          </ul>
        )}
        <span class="card-graph-span small muted">{t(`cards.period_${period}`)}</span>
      </div>
    </Frame>
  );
}

/** Ends that read well for common values, where the catalogue's range is far wider than a home sees. */
const USUAL: Record<string, [number, number]> = {
  'co2_measurement.co2': [400, 2000],
  'pm25_measurement.pm25': [0, 75],
  'pm10_measurement.pm10': [0, 150],
  'tvoc_measurement.tvoc': [0, 2],
  'temperature_measurement.temperature': [0, 40],
  'illuminance_measurement.illuminance': [0, 1000],
  'pressure_measurement.pressure': [950, 1050],
  'power_measurement.power': [0, 3500],
};

/** The ends of a gauge: the card's own, the device's limits, the usual ones, the catalogue's, else 0 to 100. */
function ends(card: CardProps<'gauge'>['card'], part: Parameters<typeof limitsOf>[0]): [number, number] {
  const { capability, value } = card.options;
  const lim = limitsOf(part, capability, value);
  const def = valueDef(capability, value);
  const usual = USUAL[`${capability}.${value}`];
  const hiDef = typeof def?.max === 'number' ? def.max : undefined;
  const lo = card.options.min ?? lim.min ?? usual?.[0] ?? def?.min ?? 0;
  let hi = card.options.max ?? lim.max ?? usual?.[1] ?? hiDef ?? 100;
  if (hi <= lo) hi = lo + 1;
  return [lo, hi];
}

const ARC = 270;

function arc(cx: number, cy: number, r: number, a0: number, a1: number): string {
  const p = (a: number) => {
    const rad = ((a - 90) * Math.PI) / 180;
    return `${(cx + r * Math.cos(rad)).toFixed(2)} ${(cy + r * Math.sin(rad)).toFixed(2)}`;
  };
  return `M${p(a0)}A${r} ${r} 0 ${a1 - a0 > 180 ? 1 : 0} 1 ${p(a1)}`;
}

export function GaugeCard({ card, size }: CardProps<'gauge'>) {
  const p = partFor(card);
  if (!p) return <Gone name={card.name} />;
  const { capability, value } = card.options;
  const r = reading(p.device.id, p.part.id, capability, value).value;
  const ok = trusted(r) && typeof r!.data === 'number';
  const [lo, hi] = ends(card, p.part);
  const v = ok ? (r!.data as number) : lo;
  const share = Math.max(0, Math.min(1, (v - lo) / (hi - lo)));
  const start = -ARC / 2;
  const unit = valueDef(capability, value)?.unit;
  const what = valueName(capability, value);
  const text = ok ? valueText(capability, value, v) : (qualityText(r, p.device) ?? DASH);
  return (
    <Frame icon={capIcon(capability)} name={card.name || partName(p.device, p.part)} href={`/device/${p.device.id}`} tone={!ok && 'is-off'} class={`card-gauge card-gauge-${size}`}>
      <div class="card-body card-gauge-body">
        <svg class="gauge-arc" viewBox="0 0 100 82" role="img" aria-label={`${what}: ${text}`}>
          <path d={arc(50, 50, 40, start, start + ARC)} class="gauge-rail" />
          {ok && share > 0 && <path d={arc(50, 50, 40, start, start + ARC * share)} class="gauge-fill" />}
          <text x="50" y="56" class={cx('gauge-value', text.length > 7 && 'is-long')} text-anchor="middle">
            {text}
          </text>
        </svg>
        <span class="small muted num">{t('cards.gauge_range', { min: quantity(lo, unit, 0), max: quantity(hi, unit, 0) })}</span>
        <span class="visually-hidden">{what}</span>
      </div>
    </Frame>
  );
}

