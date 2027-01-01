// The Energy page's Overview cards (energy/slots.tsx): the totals' figures
// (with a comparison, each with its difference from the period compared, in
// words from energy/compare.tsx, a chunk of its own, and the cost with what
// it holds beside electricity), what costs the most
// (with "Save as CSV" and "All hours as CSV", the core's file of the
// period's hours, GET /energy/export), and the devices with no meter that
// could be estimated. With the home's figures (a grid or home part), the
// parts are shares of the home's use, and the rest is "Everything else". A
// cost may be below zero at negative prices. What
// leads elsewhere does so only for whoever may go there: "Set the price" for
// whoever may configure the home (Settings › Energy), a part's row to a
// device the person sees.
import { useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { apiUrl, type EnergyQuery } from '../api/client';
import type { EnergyUse } from '../api/types';
import { deviceById } from '../home/model';
import { Button, Card, Meter, Pill, Row } from '../kit/kit';
import { errorText } from '../state/errors';
import { panel } from '../state/panel';
import { may, system } from '../state/system';
import { toast } from '../state/toasts';
import { list, quantity } from '../text/format';
import { kindName, partName } from '../text/names';
import { t } from '../text/t';
import { cost, setEstimate, watts } from '../pages/energyParts';
import { rankFile, rankRows, ranked, type RankBy, type Ranked } from './rank';
import { RankOrder, useRankBy } from './RankOrder';
import { quietPart } from './quiet';
import type { EnergyContext } from './slots';

/** The comparison's words under the totals, a chunk of its own loaded when a comparison is first shown (energy/compare.tsx). */
const Compared = quietPart(() => import('./compare').then((m) => m.Compared));

/** What a period's cost holds beside the electricity used, in words: gas, water, and what is charged each day whatever is used. */
export function added(use: EnergyUse): string[] {
  const { gas, water } = use.media ?? {};
  return [gas?.cost ? t('energy.with_gas') : '', water?.cost ? t('energy.with_water') : '', use.fixed_cost || gas?.fixed_cost || water?.fixed_cost ? t('energy.with_standing') : ''].filter(Boolean);
}

/**
 * Whether the totals say more than the headline above them does: another period than today, a comparison, a cost with
 * more in it than the electricity used, a use that is not known, or where to give the home a price.
 */
export const totalsSayMore = ({ period, current, use }: EnergyContext) => period !== 'day' || !current || !!use.compare || !system.value?.energy || use.measured_wh < 0 || added(use).length > 0;

/** The home's cost and energy for the period, each with its difference from the period compared, and how to give it a price where it has none. */
export function TotalsCard({ ctx }: { ctx: EnergyContext }) {
  const { use } = ctx;
  const total = cost(use, use.cost);
  const compared = !!use.compare;
  const more = added(use);
  return (
    <Card title={t('energy.total')}>
      <div class="stack-sm">
        <div class={compared ? 'module-stats energy-compared' : 'module-stats'}>
          {total && (
            <div class="stat">
              <span class="stat-label">{t('energy.cost')}</span>
              <span class="stat-value num">{total}</span>
              {more.length > 0 && <span class="small muted">{t('energy.with', { what: list(more) })}</span>}
              {compared && <Compared ctx={ctx} what="cost" />}
            </div>
          )}
          <div class="stat">
            <span class="stat-label">{t('energy.energy')}</span>
            {/* The home's use below zero is not known, as the pictures say it: a source is not counted yet. */}
            <span class="stat-value num">{use.home && use.measured_wh < 0 ? t('energy_flow.not_known') : quantity(use.measured_wh + use.estimated_wh, 'watt_hour', 0)}</span>
            {compared && <Compared ctx={ctx} what="energy" />}
          </div>
        </div>
        {compared && <Compared ctx={ctx} what="period" />}
        {!system.value?.energy &&
          // Settings › Energy's own test (pages/Settings.tsx, SECTIONS): whoever may configure the home.
          (may('configure') ? (
            <p class="small muted">
              {t('energy.no_price')} <Link href="/settings/energy">{t('energy.set_price')}</Link>
            </p>
          ) : (
            <p class="small muted">{t('energy.no_price_unset')}</p>
          ))}
      </div>
    </Card>
  );
}

/** A row's name: its part's, else its device's, else "A device" (never an id); "Everything else" for the rest. */
const rowName = (r: Ranked) => {
  if (!r.part) return t('energy.rest');
  const d = deviceById.value.get(r.part.device);
  const part = d?.parts.find((x) => x.id === r.part!.part);
  return d && part ? partName(d, part) : (d?.name ?? t('energy.a_device'));
};

/** `GET /energy/export` for the period shown: its period and instant, or its chosen dates, as `GET /energy` was asked; the core names the file. */
const allHours = (q: EnergyQuery) => {
  const s = new URLSearchParams();
  for (const k of ['period', 'at', 'from', 'to', 'device'] as const) if (q[k]) s.set(k, q[k]);
  return apiUrl(`/energy/export?${s}`);
};

/**
 * Every part counted, with the home's figures everything else among them, the most costly first or, as chosen
 * (energy/RankOrder.tsx), the most energy first, each with its share of the first; by energy without a price. Under it,
 * but on a wall panel, the list as a file made in the page and every hour of the period as the core's file.
 */
export function RankedCard({ ctx: { use, query } }: { ctx: EnergyContext }) {
  const [chosen, choose] = useRankBy();
  const by: RankBy = use.currency ? chosen : 'energy';
  const sent = rankRows(use);
  const rows = ranked(sent, by);
  const top = Math.max(...rows.map((r) => (by === 'cost' ? (r.cost ?? 0) : r.wh)), 0);
  return (
    <Card title={t(by === 'cost' ? 'energy.ranked' : 'energy.ranked_energy')}>
      {use.currency && rows.length > 0 && <RankOrder rows={sent} by={by} onBy={choose} name={rowName} />}
      {!rows.length && !use.hidden_parts ? (
        <p class="muted">{t('energy.nothing_counted')}</p>
      ) : (
        <div class="list">
          {rows.map((r) => {
            const p = r.part;
            const name = rowName(r);
            const bar = <Meter value={Math.max(0, by === 'cost' ? (r.cost ?? 0) : r.wh)} max={top} label={name} />;
            if (!p)
              return (
                <div class="stack-sm" key="rest">
                  <Row title={name} sub={`${quantity(r.wh, 'watt_hour', 0)} · ${t('energy.rest_sub')}`} end={<span class="num">{cost(use, r.cost) ?? ''}</span>} />
                  {bar}
                </div>
              );
            const source = p.counts && deviceById.value.get(p.counts.device);
            // A part counted from another's power leads to that device; to either only when the person sees it.
            const to = p.counts?.device ?? p.device;
            const sub = [
              quantity(p.wh, 'watt_hour', 0),
              p.estimated && p.watts !== undefined ? t(p.constant ? 'energy.constant_at' : p.by_level ? 'energy.estimated_at_full' : 'energy.estimated_at', { watts: watts(p.watts) }) : null,
              source ? t('energy.counts', { name: source.name }) : null,
            ]
              .filter(Boolean)
              .join(' · ');
            return (
              <div class="stack-sm" key={`${p.device}/${p.part}`}>
                <Row
                  href={deviceById.value.has(to) ? `/device/${to}` : undefined}
                  title={name}
                  sub={sub}
                  end={
                    <span class="cluster">
                      {p.estimated && <Pill>{t('energy.estimated')}</Pill>}
                      <span class="num">{cost(use, p.cost) ?? ''}</span>
                    </span>
                  }
                />
                {bar}
              </div>
            );
          })}
          {use.hidden_parts > 0 && <p class="small muted">{t('energy.not_named', { count: use.hidden_parts })}</p>}
        </div>
      )}
      {rows.length > 0 && !panel.value && (
        <div class="energy-actions cluster">
          <Button
            variant="quiet"
            size="sm"
            onClick={() =>
              void import('../kit/csv')
                .then((c) => c.saveCsv('energy-parts', Date.parse(use.from), Date.parse(use.to), rankFile(rows, use, rowName)))
                .catch(() => toast({ tone: 'warn', text: t('app.part_failed') }))
            }
          >
            {t('chart.save_csv')}
          </Button>
          <a class="btn btn-quiet btn-sm" href={allHours(query)} download="">
            {t('energy.all_hours_csv')}
          </a>
        </div>
      )}
    </Card>
  );
}

/** Devices with no meter: each with its kind's typical power to accept, for someone who may configure it, or a way to its page. */
export function UnmeteredCard({ ctx: { use, reload } }: { ctx: EnergyContext }) {
  const [busy, setBusy] = useState<string | null>(null);
  const accept = async (device: string, part: string, w: number) => {
    const d = deviceById.value.get(device);
    if (!d) return;
    setBusy(`${device}/${part}`);
    try {
      await setEstimate(d, part, w);
      toast({ tone: 'ok', text: t('common.saved') });
      reload();
    } catch (e) {
      toast({ tone: 'danger', text: errorText(e) });
    } finally {
      setBusy(null);
    }
  };
  return (
    <Card title={t('energy.unmetered')}>
      <div class="stack-sm">
        <p class="small muted">{t('energy.unmetered_text')}</p>
        <div class="list">
          {use.unmetered.map((u) => {
            const d = deviceById.value.get(u.device);
            const part = d?.parts.find((x) => x.id === u.part);
            if (!d || !part) return null;
            const key = `${u.device}/${u.part}`;
            const allowed = may('configure', { device: d.id, place: d.place });
            return (
              <Row
                key={key}
                title={partName(d, part)}
                sub={u.suggested_watts ? t('energy.typical', { kind: kindName(u.kind), watts: watts(u.suggested_watts) }) : t('energy.no_typical')}
                end={
                  allowed && u.suggested_watts ? (
                    <Button size="sm" busy={busy === key} onClick={() => void accept(u.device, u.part, u.suggested_watts!)}>
                      {t('energy.estimate_at', { watts: watts(u.suggested_watts) })}
                    </Button>
                  ) : allowed ? (
                    <Link href={`/device/${d.id}`}>{t('energy.set_on_device')}</Link>
                  ) : undefined
                }
              />
            );
          })}
        </div>
      </div>
    </Card>
  );
}
