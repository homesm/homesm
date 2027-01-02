// The home's floors and their plans, for what shows them beside the Plan
// page: the floors in order, the one looked at last (kept in this browser),
// and the plans that are drawn, read once for every card that shows one and
// again when the home's places are sent again, which a plan saved on another
// page does. Let go when nothing shows one any more.
import { computed, signal } from '@preact/signals';
import { useEffect } from 'preact/hooks';
import { api } from '../api/client';
import type { Device, Place } from '../api/types';
import { floorGroups, homePlace } from '../home/model';
import { places } from '../state/live';
import { t } from '../text/t';
import { asPlan, isEmpty, type Plan } from './model';

export interface FloorTab {
  /** The floor's place, or the home's for the rooms on no floor. */
  id: string;
  name: string;
  rooms: Place[];
}

/** One plan for each floor, and one for the rooms on no floor when there are any (or no floors at all). */
export const floorTabs = computed<FloorTab[]>(() => {
  const home = homePlace.value;
  const groups = floorGroups.value;
  const hasFloors = groups.some((g) => g.floor);
  return groups.filter((g) => g.floor || g.rooms.length || !hasFloors).map((g) => ({ id: g.floor?.id ?? home?.id ?? '', name: g.floor?.name ?? (hasFloors ? t('rooms.no_floor') : (home?.name ?? '')), rooms: g.rooms }));
});

const KEY = 'homesm.plan.floor';
const kept = () => {
  try {
    return localStorage.getItem(KEY) ?? '';
  } catch {
    return '';
  }
};
const last = signal(kept());
/** The floor looked at last, on the Plan page or on a card, in this browser. */
export const lastFloor = () => last.value;
export function lookAt(floor: string) {
  last.value = floor;
  try {
    localStorage.setItem(KEY, floor);
  } catch {
    /* kept for this visit only */
  }
}

/** The devices of a floor: in its rooms, or on the floor (or the home) itself. */
export const devicesOn = (floor: FloorTab, all: Device[]): Device[] => {
  const rooms = new Set(floor.rooms.map((r) => r.id));
  return all.filter((d) => rooms.has(d.place ?? '') || d.place === floor.id);
};

/** A floor's stored plan as this person sees it: without rooms no longer on the floor or not theirs to see, nor devices gone or now in a room of another floor (each device is on one plan, its floor's). */
export function planOf(stored: Plan, floor: FloorTab | undefined, all: Device[]): Plan {
  const rooms = new Set(floor?.rooms.map((r) => r.id));
  const here = new Set(floor ? devicesOn(floor, all).map((d) => d.id) : []);
  return { ...stored, rooms: stored.rooms.filter((r) => rooms.has(r.place)), items: stored.items.filter((i) => here.has(i.device)) };
}

export interface Plans {
  /** The plan of each floor that is drawn, by its id. */
  drawn: Map<string, Plan>;
  /** A plan could not be read. */
  failed: boolean;
}
const plans = signal<Plans | null>(null);
let users = 0;
/** The home's places the plans are read for, or were. */
let at: Place[] | null = null;

function read() {
  const now = places.peek();
  if (!now || at === now) return;
  at = now;
  const tabs = floorTabs.peek();
  void Promise.all(
    tabs.map((x) =>
      api.plan(x.id).then(asPlan, (e: { status?: number }) => {
        // Not theirs to see, or gone: no plan. No answer: the plan read before stays.
        if (e?.status === 403 || e?.status === 404) return undefined;
        return plans.peek()?.drawn.get(x.id) ?? null;
      }),
    ),
  ).then((got) => {
    if (at !== now) return;
    plans.value = { drawn: new Map(tabs.flatMap((x, i) => (got[i] && !isEmpty(got[i]) ? [[x.id, got[i]] as const] : []))), failed: got.includes(null) };
  });
}

/** The plans that are drawn, while the component is shown; null until they are read. */
export function usePlans(): Plans | null {
  const now = places.value;
  useEffect(() => {
    users++;
    return () => {
      if (--users) return;
      plans.value = at = null;
    };
  }, []);
  useEffect(read, [now]);
  return plans.value;
}
