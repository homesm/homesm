// The Energy page's Water tab (docs/development/ui.md, "Energy", Gas and
// Water), a chunk of its own loaded when first opened, listed only while the
// answer has `media.water` (energy/slots.tsx): while the period holds now
// and water runs, "Running now: 4 L/min for 35 min" from the live topic's
// `water` (energy/live.tsx); until the topic gives `water`, the answer's
// `running` with the time it was true, its `as_of` ("Running at 14:05: 6.5
// L/min for 4 min"), never as now; nothing while it does not run; the
// period's volume, its cost and standing charges apart; the bars in L (m³
// from 1,000 L); and the water meters, a hot water meter under the home's
// with the rest. Every figure as given.
import { useRef } from 'preact/hooks';
import type { components } from '../api/schema';
import { Card } from '../kit/kit';
import { duration, quantity, time } from '../text/format';
import { t } from '../text/t';
import { volume } from '../pages/energyParts';
import { useEnergyLive } from './live';
import { MediumChart, MediumCosts, MediumParts, Stat } from './media';
import type { EnergyContext } from './slots';

type EnergyWaterRunning = components['schemas']['EnergyWaterRunning'];

/**
 * Water running: the live topic held, and the line shown, only while the period holds now (`current`). Once the topic gives
 * `water` (running or not) while the tab shows, it wins: the answer's `running`, read again only as each hour begins, is older.
 * Until then (a topic not filled yet, or with no water the person may see), the answer's `running` with the time it was true, the
 * answer's `as_of`, and nothing without one. A component of its own, so that only this line is drawn again with each message.
 */
function Running({ running, asOf, current }: { running: EnergyWaterRunning | undefined; asOf: string | undefined; current: boolean }) {
  const { live } = useEnergyLive(current);
  const now = live?.water;
  const told = useRef(false);
  if (now) told.current = true;
  if (!current) return null;
  const run = told.current ? (now?.since ? now : null) : asOf ? (running ?? null) : null;
  if (!run) return null;
  const flow = quantity(run.flow_l_min, 'litre_per_minute', 1);
  const at = told.current ? null : time(asOf);
  const start = run.minutes < 1;
  const line = at
    ? start
      ? t('energy_media.running_at_start', { at, flow })
      : t('energy_media.running_at', { at, flow, time: duration(run.minutes * 60) })
    : start
      ? t('energy_media.running_start', { flow })
      : t('energy_media.running', { flow, time: duration(run.minutes * 60) });
  return <p class="energy-media-running">{line}</p>;
}

export function Water({ ctx: { use, current } }: { ctx: EnergyContext }) {
  const water = use.media!.water!;
  return (
    <>
      <Card title={t('energy.total')}>
        <div class="stack-sm">
          <Running running={water.running} asOf={use.as_of} current={current} />
          <div class="module-stats">
            <Stat label={t('energy_media.volume')} value={volume(water.volume_l)} />
            <MediumCosts use={use} m={water} />
          </div>
        </div>
      </Card>
      <MediumChart use={use} m={water} name={t('energy_flow.water')} tone="water" energy={false} />
      <MediumParts parts={water.parts} tone="water" energy={false} />
    </>
  );
}
