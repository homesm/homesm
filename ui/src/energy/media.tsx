// What the Gas and Water tabs share (docs/development/ui.md, "Energy", Gas
// and Water): a figure, the medium's bars over the period and its meters,
// each from `media.gas` or `media.water` of `GET /energy` as given, the UI
// adding nothing up. The bars stand an hour each with the medium's `hours`
// (a period of at most 48 hours), a month each with its `months`, else a day
// each, in its colour; the meters nest by `parent`, each level with its rest,
// signed, and why it is below zero. A chunk the two tabs share, loaded with
// the first of them.
import { useMemo } from 'preact/hooks';
import type { components } from '../api/schema';
import type { EnergyUse } from '../api/types';
import { deviceById } from '../home/model';
import { Card, Row } from '../kit/kit';
import { quantity } from '../text/format';
import { partName } from '../text/names';
import { t } from '../text/t';
import { Chart, type Bars } from '../pages/Chart';
import { periodsOf } from '../pages/chartKit';
import { cost, gasVolume, volume } from '../pages/energyParts';
import './media.css';

type Medium = components['schemas']['EnergyGas'] | components['schemas']['EnergyWater'];
type MediumPart = components['schemas']['EnergyMediumPart'];

/** A volume of the medium, in litres, as all its figures write it: gas in m³, water in whole litres, from 1,000 L in m³. */
const WRITTEN = { gas: gasVolume, water: volume };

/** A figure of the tab: its name over its value. */
export const Stat = ({ label, value }: { label: string; value: string }) => (
  <div class="stat">
    <span class="stat-label">{label}</span>
    <span class="stat-value num">{value}</span>
  </div>
);

/** The medium's cost and its standing charges, two figures as given (`cost`, `fixed_cost`), each only with a price. */
export function MediumCosts({ use, m }: { use: EnergyUse; m: Medium }) {
  const paid = cost(use, m.cost);
  const standing = cost(use, m.fixed_cost);
  return (
    <>
      {paid && <Stat label={t('energy.cost')} value={paid} />}
      {standing && <Stat label={t('energy_media.standing')} value={standing} />}
    </>
  );
}

/**
 * The bars of the period: an hour each with `hours`, a month each with `months` (over each month's own start and end), else a day
 * each; each step's energy in Wh (`energy`, gas with an energy: a step with gas and none is drawn empty) or its volume, gas's in m³,
 * water's in L.
 */
export function mediumBars(m: Medium, name: string, tone: 'gas' | 'water', energy: boolean): { bars: Bars; kind: 'hour' | 'day' | 'month' } {
  const kind = m.hours ? 'hour' : m.months?.length ? 'month' : 'day';
  const steps: { start: string; end?: string; volume_l: number; wh?: number }[] = m.hours ?? (kind === 'month' ? m.months! : m.days);
  return {
    kind,
    bars: {
      unit: energy ? 'watt_hour' : tone === 'gas' ? 'cubic_metre' : 'litre',
      periods:
        kind === 'month'
          ? steps.map((s) => ({ start: Date.parse(s.start), end: Date.parse(s.end!) }))
          : periodsOf(
              steps.map((s) => Date.parse(s.start)),
              kind,
            ),
      series: [{ name, values: steps.map((s) => (energy ? (s.wh ?? null) : tone === 'gas' ? s.volume_l / 1000 : s.volume_l)), tone }],
    },
  };
}

/**
 * The medium's bars in a card, "Gas per hour", each value written as the tab's figures write it (Wh, from 1,000 Wh kWh; gas's m³;
 * water's whole litres, from 1,000 L m³ with up to two decimals), with "Save as CSV" naming its file by the medium and the bars: gas-hours-2026-11-28.
 */
export function MediumChart({ use, m, name, tone, energy }: { use: EnergyUse; m: Medium; name: string; tone: 'gas' | 'water'; energy: boolean }) {
  // The same bars until the answer changes, so the chart keeps its cursor while the page draws again.
  const { bars, kind } = useMemo(() => mediumBars(m, name, tone, energy), [m, energy]);
  const label = t(`energy_media.per_${kind}`, { medium: name });
  return (
    <Card title={label}>
      <Chart bars={bars} from={Date.parse(use.from)} to={Date.parse(use.to)} label={label} decimals={0} format={energy ? undefined : tone === 'gas' ? (v) => gasVolume(v * 1000) : volume} file={`${tone}-${kind}s`} />
    </Card>
  );
}

const idOf = (p: { device: string; part: string }) => `${p.device}/${p.part}`;

/** A part's name as the person sees it, else its device's, else "A device" (never an id). */
const nameOf = (p: MediumPart) => {
  const d = deviceById.value.get(p.device);
  const part = d?.parts.find((x) => x.id === p.part);
  return d && part ? partName(d, part) : (d?.name ?? t('energy.a_device'));
};

/** How deep the meters nest at most (the contract's 8 levels). */
const DEEP = 8;

/**
 * The medium's meters: each part with its volume (gas's energy under it, where the period's has one, `energy`), leading to its device for a device the
 * person sees; under a part the parts whose parent it is, then its rest ("The rest of Water meter", `rest_l`, signed), with why it is
 * below zero. Lists inside the items of lists, so that a screen reader says the nesting too (`role="list"`, which a list without
 * its markers keeps only so in some browsers).
 */
export function MediumParts({ parts, tone, energy }: { parts: MediumPart[]; tone: 'gas' | 'water'; energy: boolean }) {
  if (!parts.length) return null;
  const written = WRITTEN[tone];
  const listed = new Set(parts.map(idOf));
  const under = (p: MediumPart | null) => parts.filter((c) => (p ? !!c.parent && idOf(c.parent) === idOf(p) : !c.parent || !listed.has(idOf(c.parent))));
  const branch = (p: MediumPart, depth: number) => {
    const kids = depth < DEEP ? under(p) : [];
    const name = nameOf(p);
    return (
      <li key={idOf(p)}>
        <Row
          href={deviceById.value.has(p.device) ? `/device/${p.device}` : undefined}
          title={name}
          sub={!energy || p.wh === undefined ? undefined : quantity(p.wh, 'watt_hour', 0)}
          end={<span class="num">{written(p.volume_l)}</span>}
        />
        {(kids.length > 0 || p.rest_l !== undefined) && (
          <ul class="list energy-media-under" role="list">
            {kids.map((c) => branch(c, depth + 1))}
            {p.rest_l !== undefined && (
              <li>
                <Row
                  title={t('energy_media.rest_of', { meter: name })}
                  sub={p.rest_l < 0 ? p.rest_reason && t(p.rest_reason === 'timing' ? 'energy_media.rest_timing' : 'energy_media.rest_disagree') : t('energy_media.rest_sub')}
                  end={<span class="num">{written(p.rest_l)}</span>}
                />
              </li>
            )}
          </ul>
        )}
      </li>
    );
  };
  return (
    <Card title={t('energy_media.meters')}>
      <ul class="list" role="list">
        {under(null).map((p) => branch(p, 1))}
      </ul>
    </Card>
  );
}
