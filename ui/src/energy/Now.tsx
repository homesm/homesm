// Now, the Energy page's tab of the power now (docs/development/ui.md,
// "Energy"), a chunk of its own: from the live topic `energy` (energy/live.tsx),
// the flow picture in W, its lines moving, with the sun, the battery and its
// level, the car and the lines between them as the topic gives them; what
// draws power now, the most first, each with its watts, "Estimated" on an
// estimate, greyed with its last value when it is stale, leading to its
// device's page, a charger's row saying it charges the car; everything else
// last; and what the grid carries per phase, a bar each with its watts and
// its current and voltage where measured, the largest phase the scale.
// Then the time the figures are of, a line when live values are not there
// (the topic refused, or nothing within 10 s of asking), a line while the
// home's use is not known (a source not counted yet), and how many meters
// wait for their role, for someone who may configure the home, leading to
// Settings › Energy. It draws from the live topic alone, never from the
// period's answer.
import { Link, useLocation } from 'wouter-preact';
import { deviceById } from '../home/model';
import { Card, Meter, Pill, Row, cx } from '../kit/kit';
import { panel } from '../state/panel';
import { quantity, time } from '../text/format';
import { t } from '../text/t';
import { Flow } from './Flow';
import type { EnergyLive } from '../api/types';
import { SourceMissing, deviceOf, homeWatts, itemId, liveCar, liveFlow, liveName, useEnergyLive } from './live';
import type { NowContext } from './slots';

const watts = (w: number) => quantity(w, 'watt', 0);
/** The nodes that lead to Electricity, with the sun's and the battery's figures. */
const ELECTRICITY = new Set(['grid', 'sun', 'battery']);

/**
 * What the grid carries per phase (`phases`): a bar each, as long as its power against the largest phase's, with its watts,
 * drawn or returned as it is signed from the home's side, and its current and voltage where measured; no percentage.
 */
function Phases({ phases }: { phases: NonNullable<EnergyLive['phases']> }) {
  const top = Math.max(1, ...phases.map((p) => Math.abs(p.w)));
  return (
    <Card title={t('energy_now.phases')}>
      <div class="list">
        {phases.map((p) => {
          const name = t('energy_now.phase', { n: p.phase });
          const w = p.w ? t(p.w < 0 ? 'energy.power_returned' : 'energy.power_drawn', { power: watts(Math.abs(p.w)) }) : watts(0);
          const sub = [p.a !== undefined ? quantity(p.a, 'ampere', 1) : null, p.v !== undefined ? quantity(p.v, 'volt', 0) : null].filter(Boolean).join(' · ');
          return (
            <div class="stack-sm" key={p.phase}>
              <Row title={name} sub={sub || undefined} end={<span class="num">{w}</span>} />
              <Meter value={Math.abs(p.w)} max={top} label={name} />
            </div>
          );
        })}
      </div>
    </Card>
  );
}

export function Now({ ctx }: { ctx: NowContext }) {
  const [, go] = useLocation();
  const { live, quiet } = useEnergyLive();
  const car = live && liveCar(live);
  // The device a node leads to: the car's its charger's, a part's its own.
  const leads = (id: string) => (id === 'car' ? (car?.device ?? null) : deviceOf(id));
  // On a wall panel Electricity is not let through; a part and the car lead to a device only when the person sees it.
  const tappable = (id: string) => (ELECTRICITY.has(id) ? !panel.value : deviceById.value.has(leads(id) ?? ''));
  const open = (id: string) => {
    if (!tappable(id)) return;
    go(ELECTRICITY.has(id) ? '/energy/electricity' : `/device/${leads(id)}`);
  };
  const charging = new Set((live?.chargers ?? []).map(itemId));
  // The core counts the questions only for someone who may configure the home; Settings › Energy asks them.
  const questions = live?.questions ?? 0;
  const rest = live?.unknown_w !== undefined && live.unknown_w > 0 ? live.unknown_w : 0;
  const top = Math.max(1, rest, ...(live?.devices ?? []).map((x) => x.w));
  return (
    <div class="stack energy-now">
      {quiet && (
        <p class="muted" role="status">
          {t('energy_now.quiet')}
        </p>
      )}
      {!live && !quiet && <div class="energy-loading" aria-busy="true" />}
      {live && (
        <>
          <p class="small muted">{t('energy_now.as_of', { time: time(live.at, true) })}</p>
          {questions > 0 && (
            <p class="small">
              <Link href="/settings/energy">{t('energy_now.questions', { count: questions })}</Link>
            </p>
          )}
          {homeWatts(live) === null && (
            <p>
              <SourceMissing />
            </p>
          )}
          <Card title={t('energy_now.flow')} class="energy-where">
            <Flow data={liveFlow(live)} onNode={open} tappable={tappable} screen={ctx.wall ? 0.6 : undefined} />
          </Card>
          <Card title={t('energy_now.draws')}>
            {!live.devices.length && !rest ? (
              <p class="muted">{t('energy_now.nothing')}</p>
            ) : (
              <div class="list">
                {live.devices.map((x) => {
                  const name = liveName(x.device, x.part);
                  return (
                    <div class={cx('stack-sm', x.stale && 'is-stale')} key={itemId(x)}>
                      <Row
                        href={deviceById.value.has(x.device) ? `/device/${x.device}` : undefined}
                        title={name}
                        sub={[charging.has(itemId(x)) ? t('energy_now.charging_car') : null, x.stale ? t('energy_now.stale') : null].filter(Boolean).join(' · ') || undefined}
                        end={
                          <span class="cluster">
                            {x.estimated && <Pill>{t('energy.estimated')}</Pill>}
                            <span class="num">{watts(x.w)}</span>
                          </span>
                        }
                      />
                      <Meter value={Math.max(0, x.w)} max={top} label={name} />
                    </div>
                  );
                })}
                {rest > 0 && (
                  <div class="stack-sm">
                    <Row title={t('energy.rest')} sub={t('energy_now.rest_sub')} end={<span class="num">{watts(rest)}</span>} />
                    <Meter value={rest} max={top} label={t('energy.rest')} />
                  </div>
                )}
              </div>
            )}
          </Card>
          {live.phases && live.phases.length > 0 && <Phases phases={live.phases} />}
        </>
      )}
    </div>
  );
}
