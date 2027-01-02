// "Where the energy went", the Overview's flow picture of the period
// (docs/development/ui.md, "Energy"), in Wh and from the answer of
// `GET /energy` only. A node only for what the home
// has: the grid with `grid` (its low-carbon share where the answer gives
// one, never 0 % where it does not), the sun with `solar`, the battery with
// `battery` (its level at the period's end and its losses where the answer
// gives them),
// the car for a home with one charger part (several stay items), the house,
// the three largest top-level parts and everything else, which the picture
// works out from what the house used (Flow.tsx), so that it adds up; the
// house's sources and the lines between the grid, the sun and the battery
// are the answer's `flows`, each pair as given; gas and water (`media`) as
// tiles beside it, gas in Wh where it has an energy, else in m³ (none
// counted, "0 m³"), with
// the hours its energy leaves out ("of 4.2 m³, 3 hours without energy"),
// water in litres, each written as the table writes it. A home use below
// zero (a source not counted yet) is not known, with a line saying so. Its
// lines move only for today while it runs. A tap on the grid, the sun or the
// battery opens Electricity, on the gas or the water tile its tab, on the
// car its charger's page, on a part its device's page (for a part an
// energy-from-power helper counts, the device whose power it counts); on a
// wall panel that starts on the page the picture takes about 60 % of the
// screen's height.
import { Link, useLocation } from 'wouter-preact';
import type { EnergyUse } from '../api/types';
import { deviceById } from '../home/model';
import { Card } from '../kit/kit';
import { panel } from '../state/panel';
import { may } from '../state/system';
import { textLocale } from '../text/format';
import { partName } from '../text/names';
import { t } from '../text/t';
import { gasEnergy, gasVolume } from '../pages/energyParts';
import { Flow, type FlowData } from './Flow';
import type { EnergyContext } from './slots';

/** The roles whose parts are never an item of the picture: the grid, the home's own meter, the sun, the battery, gas, water, heat. */
const NOT_ITEMS = new Set(['grid', 'home', 'solar', 'battery', 'gas', 'water', 'heat']);

/** The picture's id of a part: `<device>/<part>`. */
const idOf = (p: { device: string; part: string }) => `${p.device}/${p.part}`;

type EnergyFlow = NonNullable<EnergyUse['flows']>[number];

/** The car of the picture: the home's one charger part; with several, each stays an item. */
const carOf = (use: EnergyUse) => (use.chargers?.length === 1 ? use.chargers[0] : undefined);

/**
 * The items: the three largest top-level parts by energy, none whose parent is among the answer's parts (its energy is inside the
 * parent's), none of a role that is not an item, nor the charger that is the car or a circuit it hangs on (the circuit's energy
 * holds the car's, which has its own node; what else hangs on that circuit may be an item). The rooms take this place once
 * `GET /energy` is asked with `include=rooms`.
 */
export function periodItems(use: EnergyUse): FlowData['items'] {
  const listed = new Map(use.parts.map((p) => [idOf(p), p]));
  // The car and every part above it, out of the list one by one, so a tree that went round would end too.
  for (let p: { device: string; part: string } | undefined = carOf(use); p; ) {
    const id = idOf(p);
    p = listed.get(id)?.parent;
    listed.delete(id);
  }
  return [...listed.values()]
    .filter((p) => p.wh > 0 && !(p.role && NOT_ITEMS.has(p.role)) && !(p.parent && listed.has(idOf(p.parent))))
    .sort((a, b) => b.wh - a.wh)
    .slice(0, 3)
    .map((p) => {
      const d = deviceById.value.get(p.device);
      const part = d?.parts.find((x) => x.id === p.part);
      return { id: idOf(p), name: d && part ? partName(d, part) : (d?.name ?? t('energy.a_device')), value: p.wh, kind: 'device' as const, estimated: p.estimated };
    });
}

/**
 * The grid's low-carbon share of the period (`grid.low_carbon`): its arc's share, its kind, its device's name where the person sees
 * the device and the hours without a share; nothing where the answer has none.
 */
function periodShare(g: NonNullable<EnergyUse['grid']>): Pick<NonNullable<FlowData['grid']>, 'lowCarbon' | 'lowCarbonOf'> {
  const l = g.low_carbon;
  return l ? { lowCarbon: l.share / 100, lowCarbonOf: { kind: l.kind, source: deviceById.value.get(l.source)?.name, missing: l.hours_missing } } : {};
}

/** What went from a source to a sink over the period, as the answer's `flows` give the pair; 0 for a pair it does not have. */
const pair = (flows: EnergyFlow[], from: EnergyFlow['from'], to: EnergyFlow['to']) => flows.find((f) => f.from === from && f.to === to)?.wh ?? 0;

/** The picture of the period, or null when nothing was counted in it. */
export function periodFlow({ use, period, current }: Pick<EnergyContext, 'use' | 'period' | 'current'>): FlowData | null {
  const g = use.grid;
  const s = use.solar;
  const b = use.battery;
  const used = use.home ? use.home.wh : use.measured_wh + use.estimated_wh;
  const items = periodItems(use);
  const car = carOf(use);
  const gas = use.media?.gas;
  const gasWh = gas && gasEnergy(gas);
  const water = use.media?.water;
  if (!(used > 0) && !(g && (g.drawn_wh > 0 || g.returned_wh > 0)) && !(s && s.produced_wh > 0) && !(b && (b.charged_wh > 0 || b.discharged_wh > 0)) && !items.length && !(gas && gas.volume_l > 0) && !(water && water.volume_l > 0)) return null;
  const flows = use.flows;
  return {
    unit: 'Wh',
    moving: current && period === 'day',
    grid: g ? { drawn: g.drawn_wh, returned: g.returned_wh, ...periodShare(g) } : undefined,
    sun: s ? { produced: s.produced_wh } : undefined,
    battery: b ? { charged: b.charged_wh, discharged: b.discharged_wh, level: b.level_end, losses: b.losses_wh } : undefined,
    car: car ? { charged: car.wh, returned: car.returned_wh } : undefined,
    // The house's sources: the flows that end at it; an answer with no flows, from the grid what was drawn only in a home with
    // no sun and no battery, which needs no split, else none. Below zero, not known.
    home: {
      used: used < 0 ? null : used,
      from: flows ? { grid: pair(flows, 'grid', 'home'), sun: pair(flows, 'sun', 'home'), battery: pair(flows, 'battery', 'home') } : { grid: !s && !b ? (g?.drawn_wh ?? 0) : 0, sun: 0, battery: 0 },
    },
    items,
    // What the car gave back is its node's; every other pair as given.
    flows: (flows ?? []).flatMap((f) => (f.from === 'car' ? [] : [{ from: f.from, to: f.to, value: f.wh }])),
    gas: gas ? { ...(gasWh === undefined ? { value: gas.volume_l, unit: 'litre' } : { value: gasWh, unit: 'watt_hour' }), note: gasNote(gas) } : undefined,
    water: water ? { value: water.volume_l } : undefined,
  };
}

/**
 * Under gas's energy on its tile, when hours with gas had no energy (`hours_without_wh`), left out of it: "of 4.2 m³, 3 hours
 * without energy"; with its volume alone, which is whole, nothing. As What it cost says it under the same figure (energy/costs.tsx,
 * `gasShort`), repeated here so that neither card's chunk loads the other's.
 */
function gasNote(gas: NonNullable<NonNullable<EnergyUse['media']>['gas']>): string | undefined {
  if (!gas.hours_without_wh || gasEnergy(gas) === undefined) return undefined;
  const hours = new Intl.NumberFormat(textLocale(), { style: 'unit', unit: 'hour', unitDisplay: 'long' }).format(gas.hours_without_wh);
  return t('energy.without_wh_of', { volume: gasVolume(gas.volume_l), hours });
}

/** The nodes and tiles that open a tab of the page: the grid, the sun and the battery Electricity, with their figures; gas and water their own. */
const TABBED = new Map([
  ['grid', 'electricity'],
  ['sun', 'electricity'],
  ['battery', 'electricity'],
  ['gas', 'gas'],
  ['water', 'water'],
]);

/** The device a node leads to: the car's its charger's; a part's the one whose power a helper counts, as what costs the most leads (energy/overview.tsx), else its own. */
const leadsTo = (use: EnergyUse, id: string) => {
  if (id === 'car') return carOf(use)?.device ?? null;
  const p = use.parts.find((x) => idOf(x) === id);
  return p ? (p.counts?.device ?? p.device) : null;
};

export function WhereCard({ ctx }: { ctx: EnergyContext }) {
  const [, go] = useLocation();
  const data = periodFlow(ctx);
  if (!data) return null;
  // On a wall panel Electricity, Gas and Water are not let through; a part and the car lead to a device only when the person sees it.
  const tappable = (id: string) => (TABBED.has(id) ? !panel.value : deviceById.value.has(leadsTo(ctx.use, id) ?? ''));
  const open = (id: string) => {
    if (!tappable(id)) return;
    go(TABBED.has(id) ? `/energy/${TABBED.get(id)}` : `/device/${leadsTo(ctx.use, id)}`);
  };
  return (
    <Card title={t('energy.where')} class="energy-where">
      {data.home.used === null && (
        // As Now and the home's card say it (energy/live.tsx): a source of the home's energy is not counted yet.
        <p class="small">
          {t('energy_now.source_missing')} {may('configure') && <Link href="/settings/energy">{t('energy_now.set_up')}</Link>}
        </p>
      )}
      <Flow data={data} onNode={open} tappable={tappable} screen={ctx.wall ? 0.6 : undefined} />
    </Card>
  );
}
