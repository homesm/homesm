// The Overview's ranked list in its two orders (docs/development/ui.md,
// "Energy"): by what was paid, the default, or by the energy used, the parts
// the core counted and, with the home's figures (a grid or home part),
// everything else ranked among them. Sorting orders what the core sent and adds nothing up.
// By cost, ties go to what it would have cost at the grid's price, once the
// parts carry it (Decision 6), then to the energy; by energy, to the cost,
// then to the grid's price; then the core's own order. The grid's price
// counts only when every row carries it, so each order is a total order. A
// line says when the two orders differ: who is first in each, or that the
// order below differs. And the list as the rows of a file.
import type { EnergyPart, EnergyUse } from '../api/types';
import type { Cell } from '../kit/csv';
import { unitSymbol } from '../text/format';
import { t } from '../text/t';

/** The two orders: by what was paid, or by the energy used. */
export type RankBy = 'cost' | 'energy';

/** A part as a step of the battery's mix brings it: what it would have cost at the grid's price (Decision 6). */
type Priced = EnergyPart & { cost_at_grid_price?: number };

/** One row of the list: a part the core counted, or everything else. */
export interface Ranked {
  /** The part; null for everything else, the home's use beyond the parts. */
  part: EnergyPart | null;
  wh: number;
  /** Left out without a price; below zero when negative prices made it so. */
  cost?: number;
  /** What it would have cost at the grid's price, when the answer carries it. */
  grid?: number;
}

/** The parts as the core sent them and, with the home's figures and a rest above zero, everything else after them. */
export function rankRows(use: EnergyUse): Ranked[] {
  const out: Ranked[] = use.parts.map((p: Priced) => ({ part: p, wh: p.wh, cost: p.cost, grid: p.cost_at_grid_price }));
  if (use.home && use.rest && use.rest.wh > 0) out.push({ part: null, wh: use.rest.wh, cost: use.rest.cost, grid: use.rest.cost_at_grid_price });
  return out;
}

/**
 * The rows in an order, the most first; rows that tie keep the core's order. The grid's price breaks a tie only when
 * every row carries it: were it used between some rows and not others, A could stand before B, B before C and C before
 * A, and the order would depend on the order the rows came in.
 */
export function ranked(rows: Ranked[], by: RankBy): Ranked[] {
  const priced = rows.every((r) => r.grid !== undefined);
  const grid = (a: Ranked, b: Ranked) => (priced ? b.grid! - a.grid! : 0);
  const money = (a: Ranked, b: Ranked) => (b.cost ?? 0) - (a.cost ?? 0);
  return [...rows].sort(by === 'cost' ? (a, b) => money(a, b) || grid(a, b) || b.wh - a.wh : (a, b) => b.wh - a.wh || money(a, b) || grid(a, b));
}

/**
 * What a line under the switch says of the two orders, or null when they are
 * the same: who is first in each when that differs ("Dryer costs the most;
 * Heat pump uses the most energy."), else that the order below differs, by
 * the order not shown.
 */
export function orderLine(rows: Ranked[], by: RankBy, name: (r: Ranked) => string): string | null {
  const cost = ranked(rows, 'cost');
  const energy = ranked(rows, 'energy');
  if (cost[0] !== energy[0]) return t('energy.rank_first', { cost: name(cost[0]!), energy: name(energy[0]!) });
  if (cost.some((r, i) => r !== energy[i])) return t(by === 'cost' ? 'energy.rank_below' : 'energy.rank_below_cost');
  return null;
}

/** The list as a file's rows, in the order shown: each row's name, its energy in Wh, whether it was estimated, and with a price its cost and currency. */
export function rankFile(rows: Ranked[], use: EnergyUse, name: (r: Ranked) => string): Cell[][] {
  const money = !!use.currency;
  return [
    [t('energy.csv_device'), { text: t('energy.energy'), unit: unitSymbol('watt_hour') }, t('energy.estimated'), ...(money ? [t('energy.cost'), t('settings.currency')] : [])],
    ...rows.map((r) => [name(r), r.wh, t(r.part?.estimated ? 'common.yes' : 'common.no'), ...(money ? [r.cost, use.currency] : [])]),
  ];
}
