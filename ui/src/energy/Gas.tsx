// The Energy page's Gas tab (docs/development/ui.md, "Energy", Gas and
// Water), a chunk of its own loaded when first opened, listed only while the
// answer has `media.gas` (energy/slots.tsx): the period's volume, always in
// m³ (pages/energyParts.ts, `gasVolume`), its energy while gas was counted
// and how it is known ("Energy from the meter's own kWh.", or through the
// calorific value of the gas tariffs in force in the period, as
// `GET /energy/tariffs` gives them: "at 11.2 kWh per m³"), its cost and
// standing charges apart, its CO₂ equivalent; the hours with gas and no
// energy, with the way to Settings › Energy for whoever may configure the
// home; the bars in kWh where the gas has an energy, else in m³; and the gas
// meters. Every figure as the answer gives it.
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { request } from '../api/client';
import type { components } from '../api/schema';
import { dayOf, homeZone } from '../calendar/time';
import { Card } from '../kit/kit';
import { may } from '../state/system';
import { convert, list, num, quantity } from '../text/format';
import { t } from '../text/t';
import { gasEnergy, gasVolume } from '../pages/energyParts';
import { MediumChart, MediumCosts, MediumParts, Stat } from './media';
import type { EnergyContext } from './slots';

type Tariffs = components['schemas']['EnergyTariffs'];

/** The calorific values (kWh per m³) of the gas tariffs in force on a day from `from` to `last` (local days), each once, in their order. */
export function calorificValues(tariffs: Tariffs, from: string, last: string): number[] {
  const all = tariffs.media.gas?.tariffs ?? [];
  const out: number[] = [];
  all.forEach((x, i) => {
    const next = all[i + 1]?.valid_from;
    // A tariff holds from its day (from the start when null) until the next one's.
    if ((x.valid_from ?? '') > last || (next && next <= from)) return;
    if (x.calorific_value !== undefined && !out.includes(x.calorific_value)) out.push(x.calorific_value);
  });
  return out;
}

/** CO₂ in grams, from 1,000 g in kilograms, as Electricity's. */
const co2 = (g: number) => (Math.abs(g) >= 1000 ? quantity(convert(g, 'gram', 'kilogram'), 'kilogram', 1) : quantity(g, 'gram', 0));

/** The home's gas tariffs, read once while the tab is shown and they are `wanted`: undefined until they are in, null when they could not be read. */
function useTariffs(wanted: boolean): Tariffs | null | undefined {
  const [tariffs, setTariffs] = useState<Tariffs | null | undefined>(undefined);
  useEffect(() => {
    if (!wanted || tariffs) return;
    let live = true;
    request<Tariffs>('GET', '/energy/tariffs').then(
      (x) => live && setTariffs(x),
      () => live && setTariffs(null),
    );
    return () => {
      live = false;
    };
  }, [wanted]);
  return tariffs;
}

export function Gas({ ctx: { use } }: { ctx: EnergyContext }) {
  const gas = use.media!.gas!;
  const wh = gasEnergy(gas);
  const energy = wh !== undefined;
  const tariffs = useTariffs(gas.wh_source === 'calorific_value');
  const tz = homeZone();
  const values = tariffs ? calorificValues(tariffs, dayOf(use.from, tz), dayOf(Date.parse(use.as_of ?? use.to) - 1, tz)) : [];
  const name = t('energy_flow.gas');
  return (
    <>
      <Card title={t('energy.total')}>
        <div class="stack-sm">
          <div class="module-stats">
            <Stat label={t('energy_media.volume')} value={gasVolume(gas.volume_l)} />
            {energy && <Stat label={t('energy.energy')} value={quantity(wh, 'watt_hour', 0)} />}
            <MediumCosts use={use} m={gas} />
            {energy && gas.co2_g !== undefined && <Stat label={t('energy_media.co2')} value={co2(gas.co2_g)} />}
          </div>
          {gas.wh_source === 'meter' && <p class="small muted">{t('energy_media.from_meter')}</p>}
          {gas.wh_source === 'calorific_value' && tariffs !== undefined && (
            <p class="small muted">{values.length ? t('energy_media.from_calorific', { value: list(values.map((v) => num(v, 3))) }) : t('energy_media.from_calorific_plain')}</p>
          )}
          {energy && gas.co2_g !== undefined && <p class="small muted">{t('energy_media.co2_source')}</p>}
          {!!gas.hours_without_wh && (
            <p class="small">
              {t(gas.cost_missing ? 'energy_media.without_wh_cost' : 'energy_media.without_wh', { count: gas.hours_without_wh })}{' '}
              {may('configure') && <Link href="/settings/energy">{t('energy_media.set_calorific')}</Link>}
            </p>
          )}
        </div>
      </Card>
      <MediumChart use={use} m={gas} name={name} tone="gas" energy={energy} />
      <MediumParts parts={gas.parts} tone="gas" energy={energy} />
    </>
  );
}
