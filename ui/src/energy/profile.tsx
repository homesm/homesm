// The power profile of one day on the Electricity tab (docs/development/ui.md,
// "Energy"), loaded with it: `GET /energy/profile?day=` drawn as areas of
// power, above zero what the grid, the sun and the battery gave the home,
// below it what went back to the grid and into the battery, each stream as
// the answer signs it (from the home's side) and named by its direction in
// the readout; the home's use as a dashed line with its estimated share as a
// hatched band inside it; the morning's solar forecast as a faint line, each
// hour's expected energy as that hour's mean power. It is drawn by the day's
// own slots (276, 288 or 300 of 5 minutes), in the home's time zone, and cut
// at `as_of`. "Show as a table" gives the day by the hour from the hours of
// `GET /energy`, each ended hour's energy as its mean power, never averaged
// here. Today's is read again every 5 minutes while it is shown; a read
// again that fails keeps the profile shown with "As of" and Try again, and a
// read with no answer for 30 s has ended (the next may start, its late
// answer dropped).
import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { request } from '../api/client';
import type { components } from '../api/schema';
import type { EnergyUse } from '../api/types';
import { dayOf } from '../calendar/time';
import { Button, Card } from '../kit/kit';
import { dateTime, quantity, time } from '../text/format';
import { t } from '../text/t';
import { Chart, type Bars, type ChartLine } from '../pages/Chart';
import { HOUR } from '../pages/chartKit';

type EnergyProfile = components['schemas']['EnergyProfile'];
type EnergyForecast = components['schemas']['EnergyForecast'];

const power = (w: number) => quantity(Math.abs(w), 'watt', 0);

/** The morning's forecast as a line over the day: each hour's expected energy over that hour, which is its mean power (Wh in an hour is W). */
export function forecastLine(f: EnergyForecast | undefined): ChartLine | null {
  if (!f?.hours?.length) return null;
  return { name: t('energy.series_forecast'), tone: 'sun', look: 'faint', steps: f.hours.map((h) => ({ start: Date.parse(h.start), end: Date.parse(h.start) + HOUR, value: h.wh })) };
}

/**
 * The day's profile as areas and lines: a slot each of `slot_minutes` from `start`, `slots` of them; every slot from `as_of`
 * on empty. The grid and the battery are one series each, signed as given and named in the readout by which way they go (at
 * 0 W, neither).
 */
export function profileBars(p: EnergyProfile, forecast?: EnergyForecast): Bars {
  const start = Date.parse(p.start);
  const step = p.slot_minutes * 60e3;
  const asOf = Date.parse(p.as_of);
  const periods = Array.from({ length: p.slots }, (_, i) => ({ start: start + i * step, end: start + (i + 1) * step }));
  const cut = (v: (number | null)[] | undefined) => v && periods.map((q, i) => (q.start < asOf ? (v[i] ?? null) : null));
  const steps = (v: (number | null)[]) => periods.map((q, i) => ({ ...q, value: v[i] ?? null }));
  const { grid, solar, battery, home, estimated } = p.streams;
  const g = cut(grid);
  const s = cut(solar);
  const b = cut(battery);
  const h = cut(home);
  const e = cut(estimated);
  const f = forecastLine(forecast);
  const series: Bars['series'] = [];
  if (g) series.push({ name: t('energy.series_grid'), values: g, tone: 'grid', say: (v) => (v ? t(v < 0 ? 'energy.power_returned' : 'energy.power_drawn', { power: power(v) }) : power(0)) });
  if (s) series.push({ name: t('energy.sun'), values: s, tone: 'sun' });
  if (b) series.push({ name: t('energy.battery'), values: b, tone: 'battery', say: (v) => (v ? t(v < 0 ? 'energy.power_charging' : 'energy.power_discharging', { power: power(v) }) : power(0)) });
  const lines: ChartLine[] = [];
  // The estimated parts' power is inside the home's use: a share of it, from zero, never on top of it.
  if (e) lines.push({ name: t('energy.estimated'), steps: steps(e), tone: 'estimated', look: 'band' });
  if (h) lines.push({ name: t('energy.series_home'), steps: steps(h), tone: 'home', look: 'dashed' });
  if (f) lines.push(f);
  return { unit: 'watt', areas: true, periods, series, lines };
}

/**
 * The profile as a table, by the hour: each hour of `GET /energy`'s day that has ended by its `as_of`, each stream's energy in
 * the hour as its mean power (Wh in an hour is W), as the answer gives them apart (drawn and returned, discharged and charged),
 * and the forecast's hour.
 */
export function profileTable(use: EnergyUse): Bars {
  const asOf = Date.parse(use.as_of ?? use.to);
  const hours = (use.hours ?? []).filter((x) => Date.parse(x.start) + HOUR <= asOf);
  const of = (k: 'drawn_wh' | 'returned_wh' | 'produced_wh' | 'charged_wh' | 'discharged_wh' | 'home_wh' | 'measured_wh' | 'estimated_wh') => hours.map((x) => x[k] ?? null);
  const series: Bars['series'] = [];
  if (use.grid) {
    series.push({ name: t('energy.row_drawn'), values: of('drawn_wh') }, { name: t('energy.row_returned'), values: of('returned_wh') });
    if (use.solar) series.push({ name: t('energy.series_produced'), values: of('produced_wh') });
    if (use.battery) series.push({ name: t('energy.series_discharged'), values: of('discharged_wh') }, { name: t('energy.series_charged'), values: of('charged_wh') });
    series.push({ name: t('energy.series_home'), values: of('home_wh') });
  } else {
    series.push({ name: t('energy.series_home'), values: of(use.home ? 'home_wh' : 'measured_wh') });
    if (hours.some((x) => x.estimated_wh > 0)) series.push({ name: t('energy.estimated'), values: of('estimated_wh') });
  }
  const f = forecastLine(use.forecast);
  return { unit: 'watt', periods: hours.map((x) => ({ start: Date.parse(x.start), end: Date.parse(x.start) + HOUR })), series, lines: f ? [f] : [] };
}

/** Today's profile is read again this long after its last read ended, while it is shown and the page is visible. */
const AGAIN = 5 * 60e3;
/** A read with no answer after this has ended: the next may start, and its late answer is dropped. */
const STUCK = 30e3;

/** When what is kept on screen was read: the time, with the day when that was another day than today in the home (the Energy page's "As of"). */
export const readAt = (at: number) => (dayOf(at) === dayOf(Date.now()) ? time(at) : dateTime(at));

/**
 * The card: the day's profile, read for the day of the answer and again with each new answer of it; today's (`today`) also 5
 * minutes after each read ended while the card is shown and the page visible, and at once when the page is shown again after
 * them; one read at a time.
 */
export function ProfileCard({ use, today }: { use: EnergyUse; today: boolean }) {
  const day = dayOf(Date.parse(use.from));
  /** The day's profile as last read (`at`), and whether a read again since failed (`failed`). */
  const [read, setRead] = useState<{ day: string; profile: EnergyProfile | null; at: number; failed?: boolean } | null>(null);
  /** When the last read ended. */
  const [ended, setEnded] = useState(0);
  /** The read on its way (its day, when it was sent, its number), the day shown, and whether the card is. */
  const going = useRef<{ day: string; at: number; n: number } | null>(null);
  const reads = useRef(0);
  const shown = useRef(day);
  shown.current = day;
  const drawn = useRef(true);
  useEffect(
    () => () => {
      drawn.current = false;
    },
    [],
  );
  const get = (d: string) => {
    const g = going.current;
    if (g && g.day === d && Date.now() - g.at < STUCK) return;
    const n = ++reads.current;
    going.current = { day: d, at: Date.now(), n };
    request<EnergyProfile>('GET', `/energy/profile?day=${d}`)
      .then(
        // An answer that is no profile is one that could not be read.
        (p) => (p && typeof p.slots === 'number' && p.streams ? p : null),
        () => null,
      )
      .then((profile) => {
        // Only the newest read's answer: one that ended by STUCK and answers late is dropped.
        if (n !== reads.current) return;
        going.current = null;
        if (!drawn.current || shown.current !== d) return;
        // A read again that fails keeps the day's profile shown, marked.
        setRead((r) => (profile || !(r?.day === d && r.profile) ? { day: d, profile, at: Date.now() } : { ...r, failed: true }));
        setEnded(Date.now());
      });
  };
  useEffect(() => get(day), [day, use]);
  useEffect(() => {
    if (!today || !ended) return;
    let on = true;
    const again = () => void (on && document.visibilityState === 'visible' && get(day));
    const timer = setTimeout(again, AGAIN);
    const shownAgain = () => void (on && Date.now() - ended >= AGAIN && again());
    document.addEventListener('visibilitychange', shownAgain);
    return () => {
      on = false;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', shownAgain);
    };
  }, [today, day, ended]);
  const mine = read?.day === day ? read : null;
  const bars = useMemo(() => (mine?.profile ? profileBars(mine.profile, use.forecast) : null), [mine, use]);
  const table = useMemo(() => profileTable(use), [use]);
  const label = t('energy.profile');
  // A home with no stream the person may have shows no profile.
  if (mine?.profile && !bars?.series.length && !bars?.lines?.some((l) => l.look !== 'faint')) return null;
  return (
    <Card title={label}>
      {!mine ? (
        <div class="chart-loading" aria-busy="true" />
      ) : !mine.profile || !bars ? (
        <p class="small muted">{t('energy.profile_failed')}</p>
      ) : (
        <div class="stack-sm">
          {mine.failed && (
            <p class="small muted" role="status">
              {t('energy.as_of', { time: readAt(mine.at) })}{' '}
              <Button size="sm" variant="quiet" onClick={() => get(day)}>
                {t('common.try_again')}
              </Button>
            </p>
          )}
          <p class="small muted">{t('energy.profile_hint')}</p>
          <Chart bars={bars} asTable={table} from={Date.parse(mine.profile.start)} to={Date.parse(mine.profile.end)} label={label} decimals={0} file="energy-power" />
        </div>
      )}
    </Card>
  );
}
