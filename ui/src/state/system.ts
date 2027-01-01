// What this installation is, who is signed in, and the catalogue the core
// knows. The system and the session are read when the page opens; the
// catalogue once after signing in (it changes only with the core's version).
import { batch, computed, effect, signal } from '@preact/signals';
import { api, whenEnergyOff } from '../api/client';
import type { Capability, Catalogue, Kind, Person, Right, Rights, Session, System } from '../api/types';
import { formatPrefs, unitTable, type UnitInfo } from '../text/format';
import { own } from '../text/own';
import { deviceById, placeById } from './live';
import { panel } from './panel';

export const system = signal<System | null>(null);
export const session = signal<Session | null>(null);
export const catalogue = signal<Catalogue | null>(null);
export const people = signal<Person[] | null>(null);
/** Why the people could not be read, while no list has come since; null else. The list then stands as none for the pages that only name them. */
export const peopleUnread = signal<unknown>(null);

/** A demo's own part of the page (demo/start.tsx, docs/development/ui.md, "A demo"); null in every home that is no demo. */
export const demo = signal<typeof import('../demo/start') | null>(null);

/** Keeps the page's first `System`; in a demo its own part, and its story in the language shown, are there before anything of the home is asked for or shown. */
export async function openSystem(s: System) {
  if (s.demo && !demo.peek()) {
    const own = await import('../demo/start');
    await own.readStory(s);
    demo.value = own;
    // Asked for before the demo's door was in place; what is asked for from now on comes through it, told already.
    s = own.told(s);
  }
  setSystem(s);
}

/** An answer that was asked for before the page knew that this is a demo, and so past its door, as its story is told; in every home that is no demo, as it came. */
export const told = <T,>(answer: T): T => demo.peek()?.told(answer) ?? answer;

/** Where the home's sun is looked up: at its location, and in a demo set in another city where its clock is. */
export function sunPlace(): { latitude: number; longitude: number } | undefined {
  const { latitude, longitude } = system.value?.location ?? {};
  if (typeof latitude !== 'number' || typeof longitude !== 'number') return undefined;
  const at = { latitude, longitude };
  return demo.value?.underTheSun(at) ?? at;
}

let sunTimer: ReturnType<typeof setTimeout> | undefined;

/**
 * How values are written: in the home's time zone and unit, and over them what the person chose (text/own.ts); a wall
 * panel shows the home's unit whoever it is signed in as, and starts the week as that person chose, which its browser
 * does not hold.
 */
effect(() => {
  const s = system.value;
  const { temperature, country, clock, first_day } = own.value;
  if (!s && !country && !clock) return;
  formatPrefs.value = {
    timeZone: s?.time_zone || '',
    temperature: (!panel.value && temperature) || (s?.units?.temperature === 'fahrenheit' ? 'fahrenheit' : 'celsius'),
    country,
    clock,
    firstDay: panel.value && !demo.value && session.value ? session.value.region?.first_day : first_day,
    currency: s?.energy?.currency,
  };
});

/** Keeps the home's settings, and the sun's state with the sun: read again at the next sunrise or sunset. */
export function setSystem(read: System) {
  const s = demo.peek()?.withUnits(read) ?? read;
  system.value = s;
  clearTimeout(sunTimer);
  const at = s.sun?.changes ? Date.parse(s.sun.changes) : NaN;
  if (Number.isFinite(at)) sunTimer = setTimeout(() => void api.system().then(setSystem, () => undefined), Math.min(2 ** 31 - 1, Math.max(0, at - Date.now()) + 1000));
}

/**
 * Reads `System` again as the person who is signed in now. What only a
 * person who is signed in is told, the licence and that a program of the
 * administrator's own is attached (`developer_mode`), was not in the answer
 * the page got as a stranger: a page that signs someone in without starting
 * the event connection reads it here.
 */
export async function readSystem(): Promise<void> {
  try {
    setSystem(await api.system());
  } catch {
    /* it stays as it was read */
  }
}

export const capabilities = computed(() => {
  const m = new Map<string, Capability>();
  for (const c of catalogue.value?.capabilities ?? []) m.set(c.id, c);
  return m;
});

export const kinds = computed(() => {
  const m = new Map<string, Kind>();
  for (const k of catalogue.value?.kinds ?? []) m.set(k.id, k);
  return m;
});

let catalogueRead: Promise<void> | undefined;
/** Reads the catalogue, which anyone may, once: asked again while it is on its way, it is the same read; one that failed is made anew. */
export const loadCatalogue = () => (catalogueRead ??= readCatalogue().catch((e: unknown) => {
  catalogueRead = undefined;
  throw e;
}));

async function readCatalogue() {
  const c = await api.catalogue();
  catalogue.value = c;
  const units: Record<string, UnitInfo> = {};
  for (const u of c.units?.units ?? []) units[u.id] = { symbol: u.symbol, quantity: u.quantity, factor: u.factor, offset: u.offset };
  unitTable.value = units;
}

/**
 * Reads the people, when they have not been read or could not be read
 * before. A read that fails leaves a list that came before as it was; with
 * none, they stand as none, with why (`peopleUnread`).
 */
export async function loadPeople(force = false) {
  if (people.peek() && !peopleUnread.peek() && !force) return;
  try {
    const list = await api.people();
    batch(() => {
      people.value = list;
      peopleUnread.value = null;
    });
  } catch (e) {
    if (people.peek() && !peopleUnread.peek()) return;
    batch(() => {
      people.value = people.peek() ?? [];
      peopleUnread.value = e;
    });
  }
}

const ORDER: Right[] = ['none', 'see', 'control', 'configure', 'administer'];
const rank = (r: Right | undefined) => ORDER.indexOf(r ?? 'none');

/** A place or a device a right is asked for; a device the page knows is judged by the place it is in. */
type Where = { place?: string; device?: string };

/**
 * What rights give for the home, or for a place or device, as the core works it out (`right_for_place` and
 * `right_for_device`, crates/homesm-core/src/model.rs): the widest of the home's, of the place's and every place's
 * around it, and of the device's own. But for an administrator, a program on this machine is given by its device alone.
 * What a building shares with the home has at most its grant's right (`shared_right`, building.rs). As its place among
 * the rights, from 0, none, to 4, administer.
 */
export function levelAt(r: Rights, { place, device }: Where = {}): number {
  const d = device ? deviceById.value.get(device) : undefined;
  const s = d?.shared;
  const found = [s ? (r.shared ?? r.home) : r.devices?.[device ?? '']];
  if (r.home === 'administer' || (!s && d?.module !== 'commands')) {
    found.push(r.home);
    // At most 17 places, as the core walks (`place_chain`).
    for (let p = d ? d.place : place; p && found.length < 19; p = placeById.value.get(p)?.parent) found.push(r.places?.[p]);
  }
  return Math.min(Math.max(...found.map(rank)), s ? rank(s.right) : 4);
}

/** Whether the signed-in person has at least `need` for the home (or for a place or device). */
export function may(need: Right, where?: Where): boolean {
  const r = session.value?.rights;
  return !!r && levelAt(r, where) >= rank(need);
}

export const isAdmin = computed(() => session.value?.rights.home === 'administer');

/**
 * Whether energy is on in this page's home (`System.energy_on`, docs/contracts/api.md, "Energy is a switch"): off until
 * an administrator turns it on. While it is off, nothing reads `/energy` or holds the topic `energy`: the Energy page
 * says what Energy does (energy/off.tsx), and what else shows energy is hidden or says that it is off.
 */
export const energyOn = computed(() => !!system.value?.energy_on);

/** The core answered `409 energy_off` (a request, or the topic `energy`): energy is off in the home, and the page follows at once. */
export function energyIsOff() {
  const s = system.peek();
  if (s?.energy_on) system.value = { ...s, energy_on: false };
}
whenEnergyOff(energyIsOff);

/** Whether this installation is a building (chosen on purpose; a household otherwise). */
export const building = computed(() => session.value?.use === 'building');

/** Whether the person runs what is the installation's at `need`: a household's
 * administrator, or a building's administrator with that installation right. */
export function runs(need: Right): boolean {
  if (!building.value) return isAdmin.value;
  return rank(session.value?.installation) >= rank(need);
}
