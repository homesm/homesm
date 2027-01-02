// The power now (docs/development/ui.md, "Energy", Now): the topic `energy`
// of the event connection (`EnergyLive`, the whole object in every `state`
// and `changed` message), held while a view shows it (the Energy page's Now,
// its Water tab while it shows a period that holds now, the home's energy
// card). A lazy module of its own, shared by those views,
// so that the first load carries none of it: the store (state/live.ts)
// subscribes, and this keeps the last message and whether live values are
// there (the topic refused, or nothing came within 10 s of asking for it).
// `liveFlow` makes the flow picture of now from it, with the grid's low-carbon
// share, the sun, the battery and the car, the house's sources and the lines
// between the grid, the sun and the battery as the topic gives them and
// nothing split here; a home use below zero is not known (`homeWatts`), and
// `SourceMissing` says why. The topic refused with `energy_off` says that
// energy is off in the home, which the page then follows at once; a view that
// takes the topic again asks anew, past a refusal from before.
import { batch, signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import type { EnergyLive } from '../api/types';
import { deviceById } from '../home/model';
import { onKind, onTopic, refused, useTopics } from '../state/live';
import { energyIsOff, may } from '../state/system';
import { partName } from '../text/names';
import { t } from '../text/t';
import type { FlowData } from './Flow';

/** The topic's last message. */
export const energyLive = signal<EnergyLive | undefined>(undefined);
/** How many messages came, so that a view knows whether one came since it asked. */
const heard = signal(0);
onTopic('energy', (m) => {
  if (!m.data || typeof m.data !== 'object') return;
  batch(() => {
    energyLive.value = m.data as EnergyLive;
    heard.value++;
  });
});

// Energy is off in the home: every view that shows it follows (state/system.ts, `energyOn`).
onKind('error', (m) => {
  if (m.topic === 'energy' && m.error?.code === 'energy_off') energyIsOff();
});

/** Nothing came for this long after asking: live values are not there. */
export const QUIET = 10_000;
/** How long the store keeps a topic nobody holds before it lets it go (state/live.ts, 10 s), and a little more. */
const KEPT = 12_000;
let holders = 0;
/** When the last view let the topic go. */
let freed = 0;

/**
 * The power now while the view is shown (`on`, by default), and whether live values are not there: the topic refused, or nothing
 * within 10 s. Where a message is to come (nothing came yet, or the store had let the topic go, so the core sends its state
 * again), the last one is not shown until it does; a view that takes the topic while another holds it has the last one, which
 * is current.
 */
export function useEnergyLive(on = true): { live: EnergyLive | undefined; quiet: boolean } {
  useTopics(on && 'energy');
  const [since] = useState(() => (!heard.peek() || (!holders && Date.now() - freed > KEPT) ? heard.peek() : -1));
  const [waited, setWaited] = useState(false);
  useEffect(() => {
    if (!on) return;
    // Taken again, the topic is asked for anew (state/live.ts): a refusal from before, while energy was off, no longer holds.
    if (refused.peek().has('energy')) {
      const next = new Set(refused.peek());
      next.delete('energy');
      refused.value = next;
    }
    holders++;
    const timer = setTimeout(() => setWaited(true), QUIET);
    return () => {
      clearTimeout(timer);
      if (!--holders) freed = Date.now();
    };
  }, [on]);
  if (!on) return { live: undefined, quiet: false };
  const off = refused.value.has('energy');
  const live = off || (since >= 0 && heard.value === since) ? undefined : energyLive.value;
  return { live, quiet: off || (waited && !live) };
}

/**
 * What the home uses now: `home`, else what its parts draw, measured and estimated together; null where that is below zero, as
 * the core gives it while a source of the home's energy is not counted yet (a solar inverter waiting for its role): not known.
 */
export function homeWatts(live: EnergyLive): number | null {
  const w = live.home?.w ?? live.measured_w + live.estimated_w;
  return w < 0 ? null : w;
}

/** A part of the live topic: its name, as the person sees it, else its device's, else "A device" (never an id). */
export function liveName(device: string, part: string): string {
  const d = deviceById.value.get(device);
  const p = d?.parts.find((x) => x.id === part);
  return d && p ? partName(d, p) : (d?.name ?? t('energy.a_device'));
}

/** The flow picture's id of a part of the live topic, and back: `<device>/<part>`. */
export const itemId = (x: { device: string; part: string }) => `${x.device}/${x.part}`;
export const deviceOf = (id: string) => (id.includes('/') ? id.slice(0, id.indexOf('/')) : null);

/** The car of the picture of now: the home's one charger part; with several, each stays an item. */
export const liveCar = (live: EnergyLive) => (live.chargers?.length === 1 ? live.chargers[0] : undefined);

/**
 * The grid's low-carbon share now (`grid.low_carbon`): its arc's share, its kind and its device's name where the person sees the
 * device; nothing while it is not known (null).
 */
function liveShare(g: NonNullable<EnergyLive['grid']>): Pick<NonNullable<FlowData['grid']>, 'lowCarbon' | 'lowCarbonOf'> {
  const l = g.low_carbon;
  return l ? { lowCarbon: l.share / 100, lowCarbonOf: { kind: l.kind, source: deviceById.value.get(l.source)?.name } } : {};
}

/**
 * The items of the picture of now: the three parts drawing the most, but the car's charger and any circuit it hangs on (whose power
 * holds the car's), and none that is inside another part drawing now (its power is inside that one's). The topic gives no tree, so
 * a part's parent is its device's own setting (`energy.parent`).
 */
function liveItems(live: EnergyLive): EnergyLive['devices'] {
  type Ref = { device: string; part: string };
  const listed = new Set(live.devices.map(itemId));
  const parentOf = (x: Ref): Ref | undefined => deviceById.value.get(x.device)?.parts.find((p) => p.id === x.part)?.energy?.parent ?? undefined;
  /** The parts above one, the nearest first; at most the contract's 8 levels. */
  const above = (x: Ref) => {
    const out: string[] = [];
    for (let p = parentOf(x); p && out.length < 8; p = parentOf(p)) out.push(itemId(p));
    return out;
  };
  const car = liveCar(live);
  if (car) for (const id of [itemId(car), ...above(car)]) listed.delete(id);
  return live.devices.filter((x) => listed.has(itemId(x)) && !above(x).some((id) => listed.has(id))).slice(0, 3);
}

/**
 * The flow picture of now, from the live topic only: the grid from `grid.w` (drawn above 0, returned below) with its low-carbon
 * share where it is known, the sun from
 * `solar.w`, the battery from `battery.w` (discharging above 0, charging below, signed from the home's side) with its level, the
 * car for a home with one charger part (into the car above 0, from it below), the house from what the home uses now (not known
 * below zero), its sources from `home.from` and the lines between the grid, the sun and the battery from `flows`, as given (with
 * neither, from the grid what is drawn only in a home with no sun and no battery, which needs no split; else no line into the
 * house), the three parts drawing the most but the car's (`liveItems`); everything else is the picture's own, what the house uses
 * beyond the car and them; a node whose value is the last known is stale.
 */
export function liveFlow(live: EnergyLive): FlowData {
  const g = live.grid;
  const s = live.solar;
  const b = live.battery;
  const car = liveCar(live);
  const drawn = g ? Math.max(0, g.w) : 0;
  const from = live.home?.from;
  return {
    unit: 'W',
    moving: true,
    grid: g ? { drawn, returned: Math.max(0, -g.w), stale: !!g.stale, ...liveShare(g) } : undefined,
    sun: s ? { produced: s.w, stale: !!s.stale } : undefined,
    battery: b ? { charged: Math.max(0, -b.w), discharged: Math.max(0, b.w), level: b.level, stale: !!b.stale } : undefined,
    car: car ? { charged: Math.max(0, car.w), returned: Math.max(0, -car.w), stale: !!car.stale } : undefined,
    home: { used: homeWatts(live), from: from ? { grid: from.grid, sun: from.sun, battery: from.battery } : { grid: !s && !b ? drawn : 0, sun: 0, battery: 0 } },
    items: liveItems(live).map((x) => ({ id: itemId(x), name: liveName(x.device, x.part), value: x.w, kind: 'device' as const, estimated: x.estimated, stale: !!x.stale })),
    // What the car gives back is its node's line; every other pair as given.
    flows: (live.flows ?? []).flatMap((f) => (f.from === 'car' ? [] : [{ from: f.from, to: f.to, value: f.w }])),
  };
}

/**
 * The line while the home's use now is not known (`homeWatts` null: the core's home use below zero, as while a solar inverter
 * waits for its role): a source of the home's energy is not counted yet, and for someone who may configure the home, the way to
 * Settings › Energy, where sources are given their roles.
 */
export function SourceMissing({ class: cls = 'small' }: { class?: string }) {
  return (
    <span class={cls}>
      {t('energy_now.source_missing')} {may('configure') && <Link href="/settings/energy">{t('energy_now.set_up')}</Link>}
    </span>
  );
}
