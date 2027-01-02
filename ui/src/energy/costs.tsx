// "What it cost", the Overview's totals table (docs/development/ui.md,
// "Energy"): a row for each source the answer of `GET /energy` has, with its
// energy and its cost, the fixed charges and the net total, which may be
// below zero; the credit for what was returned with its minus sign; the sun
// used at home with the money it saved beside it, never in the net total; the
// battery's energy to the home, energy only (what it held was paid for when
// drawn); its losses with their cost beside them, which is inside what was
// drawn, never a cost of its own; gas and water (`media`), each with its
// standing charges on a row of its own. The rows are a list (`COST_ROWS`).
// Under it, "Check against a bill" for whoever sees the home's whole figures
// (its sheet a chunk of its own, loaded when opened), and the lines the
// figures cannot say themselves.
import { useState } from 'preact/hooks';
import type { EnergyUse } from '../api/types';
import { deviceById } from '../home/model';
import { Button, Card } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { isAdmin } from '../state/system';
import { formatPrefs, quantity, textLocale } from '../text/format';
import { t } from '../text/t';
import { cost, energySplit, gasEnergy, gasVolume, isoDay, volume } from '../pages/energyParts';
import { flagLines } from './flags';
import type { EnergyContext } from './slots';
import './costs.css';

/** Check against a bill: loaded when opened. */
const BillSheet = lazyPart(() => import('./bills/BillSheet').then((m) => m.BillSheet));

/**
 * Whether the person sees the home's whole figures, as a bill is kept for: the grid or home part the figures come from (`home` of
 * the answer), or in a home without one, an administrator.
 */
export const seesWhole = (use: EnergyUse) => !!use.home || isAdmin.value;

/** The bill sheet's first guess: the period's first and last day, the last not after today. */
function billOf(use: EnergyUse): { from: string; to: string } {
  const tz = formatPrefs.value.timeZone;
  const today = isoDay(Date.now(), tz);
  const last = isoDay(Date.parse(use.to) - 1, tz);
  return { from: isoDay(Date.parse(use.from), tz), to: last < today ? last : today };
}

/** The meter the home's figures come from: its home part, else its first grid part. */
export function homeMeter(use: EnergyUse): string | undefined {
  return use.home ? (use.home.meter?.device ?? use.grid?.parts[0]?.device) : undefined;
}

/** A line each for what the totals cannot say themselves, only when it applies. */
export function notes(use: EnergyUse): string[] {
  const name = (id: string) => deviceById.value.get(id)?.name ?? t('energy.a_device');
  const out: string[] = [];
  const meter = homeMeter(use);
  if (meter && use.rest && use.rest.wh < 0) out.push(t('energy.over', { energy: quantity(-use.rest.wh, 'watt_hour'), meter: name(meter) }));
  const refused = use.price_refused;
  if (refused) out.push(t('energy.price_refused', { device: name(refused.device), currency: refused.currency, home: refused.home_currency }));
  else if (use.fixed_price_hours && use.price_device) out.push(t('energy.fixed_price_hours', { count: use.fixed_price_hours, device: name(use.price_device) }));
  return [...out, ...flagLines(use.flags)];
}

/** A count of hours or days in words, its plural as the language has it: "3 hours", "1 day". */
export const counted = (n: number, unit: 'hour' | 'day') => new Intl.NumberFormat(textLocale(), { style: 'unit', unit, unitDisplay: 'long' }).format(n);

/**
 * What the Overview says beside gas's figure when hours with gas had no energy (`hours_without_wh`), left out of its energy and
 * cost: under its energy "of 4.2 m³, 3 hours without energy"; with its volume alone, which is whole, only where its cost leaves
 * them out (`cost_missing`, `withCost`), "3 hours without energy"; else nothing. The flow picture's gas tile says the first
 * (energy/where.tsx, `gasNote`).
 */
export function gasShort(use: EnergyUse, withCost: boolean): string | undefined {
  const g = use.media?.gas;
  if (!g?.hours_without_wh) return undefined;
  const hours = counted(g.hours_without_wh, 'hour');
  return gasEnergy(g) !== undefined ? t('energy.without_wh_of', { volume: gasVolume(g.volume_l), hours }) : withCost && g.cost_missing ? t('energy.without_wh', { hours }) : undefined;
}

/**
 * A row of the table: what it names, its energy in Wh or (gas without an energy, water) its volume as written, what its figures leave out
 * (`note`, under its amount), its cost (a credit with its minus sign), and whether it is the total.
 */
export interface CostRow {
  label: string;
  wh?: number;
  volume?: string;
  note?: string;
  cost?: number;
  /** Words in the cost's place that are no cost of the row's own, never in the total: the money the sun saved, the losses' share of what was drawn. */
  aside?: string;
  total?: boolean;
}

/** The table's rows, the lowest order first; each gives its row, or null where the answer has no such source. */
export const COST_ROWS: { id: string; order: number; row: (use: EnergyUse) => CostRow | null }[] = [
  { id: 'drawn', order: 10, row: (u) => (u.grid ? { label: t('energy.row_drawn'), wh: u.grid.drawn_wh, cost: u.grid.cost } : null) },
  // What was returned, when something was: a credit, taken off the total, shown below zero ("−€0.42"), or above at a negative
  // export price.
  { id: 'returned', order: 20, row: (u) => (u.grid && u.grid.returned_wh > 0 ? { label: t('energy.row_returned'), wh: u.grid.returned_wh, cost: u.grid.credit === undefined ? undefined : -u.grid.credit || 0 } : null) },
  { id: 'used', order: 30, row: (u) => (u.grid ? null : { label: t('energy.row_used'), wh: u.home ? u.home.wh : u.measured_wh + u.estimated_wh, cost: u.energy_cost }) },
  // The sun used at home, straight away and through the battery, with what it saved beside it: never taken off the net total.
  {
    id: 'sun',
    order: 40,
    row: (u) => {
      const saved = cost(u, u.solar?.saved);
      return u.solar?.used_wh === undefined ? null : { label: t('energy.row_sun'), wh: u.solar.used_wh, aside: saved ? t('energy.row_saved', { money: saved }) : undefined };
    },
  },
  // The battery's energy to the home, energy only: what it held was paid for when it was drawn.
  { id: 'battery', order: 50, row: (u) => (u.battery?.to_home_wh === undefined ? null : { label: t('energy.row_battery'), wh: u.battery.to_home_wh }) },
  // Its losses, for a day or longer as the core gives them, with their share of the stored energy's cost beside them: inside what
  // was drawn, so no cost of their own.
  {
    id: 'losses',
    order: 55,
    row: (u) => {
      const lost = cost(u, u.battery?.losses_cost);
      return u.battery?.losses_wh === undefined ? null : { label: t('energy.row_losses'), wh: u.battery.losses_wh, aside: lost ? t('energy.row_losses_cost', { money: lost }) : undefined };
    },
  },
  // Gas in kWh where it has an energy, else its volume in m³, with the hours its figures leave out; water's volume; each with its
  // cost, as given.
  {
    id: 'gas',
    order: 60,
    row: (u) => {
      const g = u.media?.gas;
      const wh = g && gasEnergy(g);
      return g ? { label: t('energy_flow.gas'), ...(wh === undefined ? { volume: gasVolume(g.volume_l) } : { wh }), note: gasShort(u, !!u.currency), cost: g.cost } : null;
    },
  },
  { id: 'water', order: 70, row: ({ media: m }) => (m?.water ? { label: t('energy_flow.water'), volume: volume(m.water.volume_l), cost: m.water.cost } : null) },
  // Electricity's fixed charges, named so beside gas's or water's standing charges: "Electricity standing charge (30 days)".
  {
    id: 'fixed',
    order: 80,
    row: (u) => {
      if (u.fixed_cost === undefined) return null;
      const d = u.days_charged;
      const label =
        u.media?.gas || u.media?.water
          ? d
            ? t('energy.row_standing_electricity_days', { days: counted(d, 'day') })
            : t('energy.row_standing_electricity')
          : d
            ? t('energy.row_fixed', { count: d })
            : t('energy.row_fixed_plain');
      return { label, cost: u.fixed_cost };
    },
  },
  // Each medium's standing charges on a row of their own, as the net total holds them.
  { id: 'gas_fixed', order: 82, row: ({ media: m }) => (m?.gas?.fixed_cost === undefined ? null : { label: t('energy.row_standing_gas'), cost: m.gas.fixed_cost }) },
  { id: 'water_fixed', order: 84, row: ({ media: m }) => (m?.water?.fixed_cost === undefined ? null : { label: t('energy.row_standing_water'), cost: m.water.fixed_cost }) },
  { id: 'net', order: 90, row: (u) => (u.cost === undefined ? null : { label: t('energy.row_net'), cost: u.cost, total: true }) },
];

export function CostsCard({ ctx: { use } }: { ctx: EnergyContext }) {
  const [bill, setBill] = useState(false);
  const priced = !!use.currency;
  const rows = [...COST_ROWS].sort((a, b) => a.order - b.order).flatMap((r) => r.row(use) ?? []);
  const body = rows.filter((r) => !r.total);
  const totals = rows.filter((r) => r.total);
  const hourly = use.price === 'hourly' && use.price_device ? deviceById.value.get(use.price_device)?.name : undefined;
  const meter = homeMeter(use);
  // With a volume among the rows, the column is the amount, energy or volume.
  const volumes = body.some((r) => r.volume !== undefined);
  const line = (r: CostRow) => (
    <tr key={r.label} class={r.total ? 'is-total' : undefined}>
      <th scope="row">{r.label}</th>
      <td class="num">
        {r.volume ?? (r.wh === undefined ? '' : quantity(r.wh, 'watt_hour', 0))}
        {r.note && <div class="small muted energy-note">{r.note}</div>}
      </td>
      {priced && <td class={r.aside ? 'num muted' : 'num'}>{r.aside ?? cost(use, r.cost) ?? ''}</td>}
    </tr>
  );
  return (
    <Card title={t(priced ? 'energy.costs' : 'energy.costs_energy')}>
      <div class="stack-sm">
        <table class="energy-table">
          <caption class="visually-hidden">{t(priced ? 'energy.costs_caption' : 'energy.costs_caption_energy')}</caption>
          <thead>
            <tr>
              <th scope="col">{t('energy.source')}</th>
              <th scope="col" class="num">
                {t(volumes ? 'energy.amount' : 'energy.energy')}
              </th>
              {priced && (
                <th scope="col" class="num">
                  {t('energy.cost')}
                </th>
              )}
            </tr>
          </thead>
          <tbody>{body.map(line)}</tbody>
          {totals.length > 0 && <tfoot>{totals.map(line)}</tfoot>}
        </table>
        {seesWhole(use) && (
          <div>
            <Button size="sm" variant="quiet" icon="price" onClick={() => setBill(true)}>
              {t('ebill.open')}
            </Button>
          </div>
        )}
        {bill && <BillSheet {...billOf(use)} currency={use.currency} onClose={() => setBill(false)} />}
        <p class="small muted">{meter ? t('energy.whole_counted', { meter: deviceById.value.get(meter)?.name ?? t('energy.a_device') }) : energySplit(use)}</p>
        {hourly && <p class="small muted">{t('energy.hourly_price', { device: hourly })}</p>}
        {notes(use).map((text) => (
          <p class="small muted" key={text}>
            {text}
          </p>
        ))}
      </div>
    </Card>
  );
}
