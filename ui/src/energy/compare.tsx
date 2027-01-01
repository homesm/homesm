// What the period is compared with, in words under the Overview's totals
// (docs/development/ui.md, "Energy", The comparison): a chunk of its own with
// its texts, loaded when a comparison is first drawn (energy/overview.tsx).
// The core gives the compared period's answer apart (`compare` of
// `GET /energy`, cut at the same moment while the period runs); the one sum
// the UI does is here, a figure as the totals show it less the compared one
// as they would show it, for the difference in words: "€1.10 less than the
// same time last week (€13.50)", never as a percentage. Where the compared
// answer lacks the figure, nothing is said of it; where either answer has
// hours no tariff priced, that is said in place of the difference of costs;
// an energy the totals read as "Not known" (the home's use below zero) is
// compared with nothing.
// The compared period's name is energy/than.ts's, which Electricity's faint
// marks share.
import { dayOf, daysBetween, homeZone } from '../calendar/time';
import { clockDate, convert, displayUnit, money, quantity, time } from '../text/format';
import { t } from '../text/t';
import type { EnergyContext } from './slots';
import { thanOf } from './than';

const HOUR = 3600e3;
const energy = (wh: number) => quantity(wh, 'watt_hour', 0);
/** The energy at the top of the totals, as overview.tsx shows it; null where it reads "Not known" (the home's use below zero). */
const shownWh = (u: { measured_wh: number; estimated_wh: number; home?: unknown }) => (u.home && u.measured_wh < 0 ? null : u.measured_wh + u.estimated_wh);

/**
 * A kind of figure: `text`, a value as the totals write it; `steps`, the value they write, as a whole number of its smallest step
 * (cents, watt-hours); `say`, a number of steps in words, as exact as it is.
 */
export interface Figure {
  text: (v: number) => string;
  steps: (v: number) => number;
  say: (steps: number) => string;
}

/** `v` as Intl writes it with at most `d` decimals (its rounding, whatever the language), in whole units of its last decimal. */
const rounded = (v: number, d: number) => Math.round(Number(new Intl.NumberFormat('en', { maximumFractionDigits: d, useGrouping: false }).format(v)) * 10 ** d);

/** Money in a currency, as money() writes it: with the currency's own decimals (two where the browser does not know it). */
export function moneyFigure(currency: string): Figure {
  let d = 2;
  try {
    d = new Intl.NumberFormat('en', { style: 'currency', currency }).resolvedOptions().maximumFractionDigits ?? 2;
  } catch {
    /* money()'s own way for a currency the browser does not know */
  }
  return { text: (v) => money(v, currency), steps: (v) => rounded(v, d), say: (n) => money(n / 10 ** d, currency) };
}

/** Energy as quantity() writes the totals' (watt-hours, kWh from 1,000 Wh with two decimals below 10 kWh and one from 10), in whole watt-hours. */
export const energyFigure: Figure = {
  text: energy,
  steps: (wh) => {
    const unit = displayUnit('watt_hour', wh);
    if (unit === 'watt_hour') return rounded(wh, 0);
    const v = convert(wh, 'watt_hour', unit);
    const d = Math.abs(v) < 10 ? 2 : 1;
    return Math.round(convert(rounded(v, d) / 10 ** d, unit, 'watt_hour'));
  },
  say: (wh) => quantity(wh, 'watt_hour', 0, true),
};

/** A figure against its compared one in words, each as the totals write it: no change where both read the same amount, else more or less by the difference of the two. */
export function difference(asked: number, compared: number, kind: Figure, than: string): string {
  const d = kind.steps(asked) - kind.steps(compared);
  const figure = kind.text(compared);
  if (d === 0) return t('energy.compare_same', { than, figure });
  return t(d > 0 ? 'energy.compare_more' : 'energy.compare_less', { diff: kind.say(Math.abs(d)), than, figure });
}

/**
 * Under the totals: `cost` and `energy`, a figure's difference from the compared period's, under it, when both answers give it in
 * the same currency, a cost's only when neither answer has hours no tariff priced (`unpriced_hours`; else how many the compared
 * period, or this one, has); `period`, while the period runs, where the compared one is cut ("Compared up to the same moment:
 * 14:05 on Monday 23 November."), or, when the compared one counts whole and is longer or shorter, how many days each has (for a
 * chosen period, hours).
 */
export function Compared({ ctx, what }: { ctx: EnergyContext; what: 'cost' | 'energy' | 'period' }) {
  const { use } = ctx;
  const c = use.compare;
  const than = thanOf(ctx);
  if (!c || !than) return null;
  let line: string | null = null;
  if (what === 'cost') {
    const cur = use.currency;
    if (cur && c.currency === cur && use.cost !== undefined && c.cost !== undefined)
      line = c.unpriced_hours
        ? t('energy.compare_unpriced', { count: c.unpriced_hours })
        : use.unpriced_hours
          ? t('energy.compare_unpriced_this', { count: use.unpriced_hours })
          : difference(use.cost, c.cost, moneyFigure(cur), than);
  } else if (what === 'energy') {
    // Nothing said of an energy that is not known, here or in the period compared.
    const [a, b] = [shownWh(use), shownWh(c)];
    if (a !== null && b !== null) line = difference(a, b, energyFigure, than);
  }
  else {
    const tz = homeZone();
    if (c.cut && Date.parse(c.cut) < Date.parse(c.to)) {
      const year = dayOf(c.cut, tz).slice(0, 4) !== dayOf(Date.now(), tz).slice(0, 4);
      line = t('energy.compare_cut', { time: time(c.cut), date: clockDate(c.cut, 'long', year) });
    } else if (ctx.period === 'chosen') {
      // A chosen period is compared by its hours (the one before is as many), which span other local days across a clock change.
      const hours = (u: { from: string; to: string }) => Math.round((Date.parse(u.to) - Date.parse(u.from)) / HOUR);
      if (hours(use) !== hours(c)) line = t('energy.compare_hours', { count: hours(c), hours: hours(use) });
    } else {
      const days = (u: { from: string; to: string }) => daysBetween(dayOf(u.from, tz), dayOf(u.to, tz));
      if (days(use) !== days(c)) line = t('energy.compare_days', { count: days(c), days: days(use) });
    }
  }
  return line && <span class="small muted">{line}</span>;
}
