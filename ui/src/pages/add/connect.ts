// How devices connect, from what the modules say: the ways of connecting
// ("Add a device" asks "How does it connect?"), the networks the modules
// report, the network a device is on, and the set-up conversations that
// belong to each. A person never needs to know which module does what.
import { effect } from '@preact/signals';
import { api } from '../../api/client';
import type { Device, Module, ModuleFlow, ModuleNetwork } from '../../api/types';
import { placeName } from '../../home/model';
import { modules } from '../../state/live';
import { building, runs } from '../../state/system';
import { t } from '../../text/t';

/** The ways of connecting "Add a device" offers, in its order. Thread joins here when a module connects it. */
export const HOWS = ['zigbee', 'zwave', 'matter', 'bluetooth', 'lan', 'infrared', 'service', 'home'] as const;
export type How = (typeof HOWS)[number];
export const isHow = (x: string | undefined): x is How => !!x && (HOWS as readonly string[]).includes(x);

/** Kinds of radio network: a module that connects one of them alone has networks of that kind even when it leaves `type` out. */
const RADIO_KINDS = ['zigbee', 'bluetooth', 'thread', 'matter', 'zwave'];

/** The kinds of network HomeSM runs, in the order the Networks page shows them. */
export const NET_KINDS = ['zigbee', 'zwave', 'thread', 'matter', 'bluetooth'] as const;
export type NetKind = (typeof NET_KINDS)[number];
export const isNetKind = (x: string | undefined): x is NetKind => !!x && (NET_KINDS as readonly string[]).includes(x);

/** The kinds of network some module offers, on or off (`GET /modules` lists every module with what it connects). */
export function kindsOffered(list = modules.value ?? []): NetKind[] {
  return NET_KINDS.filter((k) => modulesFor(k, list).length > 0 || networksOf(list, k).length > 0);
}

export const ready = (m: Module) => m.enabled && (m.state === 'running' || m.state === 'degraded');
/** Whether the module's program is connected and takes requests: also while it is `failing`, as when its only network's radio cannot be reached, when a person needs to restart that network. */
export const connected = (m: Module) => m.enabled && (m.state === 'running' || m.state === 'degraded' || m.state === 'failing');
export const connectsOf = (m: Module): string[] => m.connects ?? [];

/**
 * Whether "Add a device" and the Networks page may turn a module on by
 * themselves, for an administrator: one of HomeSM's own that is off. A
 * program of the administrator's own (`Module.developer`) and an app from
 * the Marketplace (`Module.app`) are turned on only at their own switch on
 * the Modules page: turning one off there is how it is cut from the home,
 * and no other page starts it again. One that is not there to be turned on
 * (`available`: false, in a demo) never is.
 */
export const mayTurnOn = (m: Module) => !m.enabled && !m.developer && !m.app && m.available !== false;

/** A program of the administrator's own or an app that is turned off: a page that would use it says so and points at its switch. */
export const ownOff = (m: Module) => (!!m.developer || !!m.app) && !m.enabled;

/**
 * The modules "Add a device" turns on when a way of connecting is opened by
 * an administrator: the ones of HomeSM's own that are off, and only when no
 * module of the way runs or is starting.
 */
export function toTurnOn(how: string, list = modules.value ?? []): Module[] {
  const mods = modulesFor(how, list);
  if (mods.some(ready) || mods.some((m) => m.enabled && m.state === 'starting')) return [];
  return mods.filter(mayTurnOn);
}

/** The modules that connect devices this way. */
export function modulesFor(how: string, list = modules.value ?? []): Module[] {
  return list.filter((m) => connectsOf(m).includes(how));
}

/** The set-up conversations of a module that add devices or set up a network this way (never one that reconnects a device).
 * In a building a flat's people start only those that prove they hold what they add (`possession`). */
export function flowsFor(m: Module, how: string, purpose?: 'add' | 'network'): ModuleFlow[] {
  const only = connectsOf(m).length === 1;
  const flat = building.value && !runs('configure');
  return (m.setup_flows ?? []).filter(
    (f) =>
      (f.connects ? f.connects === how : only || connectsOf(m)[0] === how) &&
      (purpose ? f.purpose === purpose : f.purpose === 'add' || f.purpose === 'network') &&
      (!flat || (f.purpose === 'add' && !!f.possession)),
  );
}

/** What kind of network it is, or undefined for a connection of the module's own (a broker, a cloud service). */
export function networkKind(m: Module, n: ModuleNetwork): string | undefined {
  if (n.type) return n.type;
  const radio = connectsOf(m).filter((c) => RADIO_KINDS.includes(c));
  return radio.length === 1 && connectsOf(m).length === 1 ? radio[0] : undefined;
}

export interface Net {
  module: Module;
  net: ModuleNetwork;
  kind: string;
}

/** Every network devices are on, of the modules that are on; of one kind when asked. */
export function networksOf(list = modules.value ?? [], kind?: string): Net[] {
  const out: Net[] = [];
  for (const m of list) {
    if (!m.enabled) continue;
    for (const n of m.networks ?? []) {
      const k = networkKind(m, n);
      if (k && (!kind || k === kind)) out.push({ module: m, net: n, kind: k });
    }
  }
  return out;
}

/** The network a device is on: the one it names, or its module's only network of a kind (a service is on none it does not name). */
export function deviceNetwork(d: Device, list = modules.value ?? []): Net | undefined {
  const m = list.find((x) => x.id === d.module);
  if (!m) return undefined;
  const nets = networksOf([m]);
  if (d.network) return nets.find((n) => n.net.id === d.network);
  const kinds = new Set(nets.map((n) => n.kind));
  return !d.service && nets.length === 1 && kinds.size === 1 ? nets[0] : undefined;
}

/**
 * How a device on no network is connected: its module's first way. A service (`Device.service`: a forecast, a price)
 * of a module that has several ways is an online service, whatever that module's devices use. Undefined for what
 * HomeSM keeps itself.
 */
export function wayOf(d: Device, list = modules.value ?? []): string | undefined {
  const m = list.find((x) => x.id === d.module);
  const ways = m ? connectsOf(m) : [];
  const way = d.service && ways.length > 1 ? 'service' : ways[0];
  return way === 'home' ? undefined : way;
}

/** Whether devices join a network through a pairing window: it says so, or it is the one network of a module that offers pairing. */
export const pairs = (n: Net) => !!n.net.pairing || ((n.module.offers ?? []).includes('pairing') && networksOf([n.module]).length === 1);

/** The devices on a network. */
export function devicesOn(n: Net, list: Device[]): Device[] {
  return list.filter((d) => d.module === n.module.id && deviceNetwork(d)?.net.id === n.net.id);
}

/** The address of a network's page. */
export const networkHref = (n: Net) => `/settings/networks/${encodeURIComponent(n.module.id)}/${encodeURIComponent(n.net.id)}`;

/** A kind of network or way of connecting, in words. */
export function howName(kind: string): string {
  switch (kind) {
    case 'zigbee':
      return t('net.kind.zigbee');
    case 'bluetooth':
      return t('net.kind.bluetooth');
    case 'thread':
      return t('net.kind.thread');
    case 'matter':
      return t('net.kind.matter');
    case 'zwave':
      return t('net.kind.zwave');
    case 'lan':
      return t('net.kind.lan');
    case 'infrared':
      return t('net.kind.infrared');
    case 'service':
      return t('net.kind.service');
    default:
      return kind;
  }
}

/** A network's or a radio's state in words. */
export function stateName(state: string | undefined): string {
  switch (state) {
    case 'running':
      return t('net.state.running');
    case 'starting':
      return t('net.state.starting');
    case 'failed':
      return t('net.state.failed');
    default:
      return t('net.state.stopped');
  }
}

export const stateTone = (state: string | undefined) => (state === 'running' ? 'ok' : state === 'starting' ? 'info' : state === 'failed' ? 'danger' : 'neutral');

/** A network's own name: its title when it says what it is ("Simulated Zigbee network"), else its kind and its title. */
export function plainName(n: Net): string {
  const kind = howName(n.kind);
  const title = n.net.title;
  if (!title) return kind;
  return title.toLocaleLowerCase().includes(kind.toLocaleLowerCase()) ? title : `${kind} · ${title}`;
}

const same = (a: Net, b: Net) => a.module.id === b.module.id && a.net.id === b.net.id;

/**
 * A network's name, unique among the home's: its own name, and its radio
 * after it when another network of its kind has that name too ("Zigbee
 * network · SMHUB radio 1" beside "Zigbee network · SLZB-Ultima3 radio 1").
 */
export function netName(n: Net, list = modules.value ?? []): string {
  const name = plainName(n);
  const radio = radioOf(n.net);
  const twin = radio && networksOf(list, n.kind).some((x) => !same(x, n) && plainName(x) === name);
  return twin ? `${name} · ${radio}` : name;
}

/** Its name with its radio, as a device's page says where the device is: "Zigbee network · SMHUB radio 1". */
export function netWithRadio(n: Net): string {
  const radio = radioOf(n.net);
  return radio ? `${plainName(n)} · ${radio}` : plainName(n);
}

/** The conversation that finds and sets a network's best channel, when it lists one (`purpose` `channel`). */
export function channelFlow(n: Net): ModuleFlow | undefined {
  return (n.module.setup_flows ?? []).find((f) => f.purpose === 'channel' && (n.net.setup ?? []).includes(f.id));
}

/** The first radio's name, for a network's line. */
export const radioOf = (n: ModuleNetwork) => n.radios?.[0]?.title;

/** A radio with the room it is in: "SMHUB radio 1 · Living room". */
export function radioWithRoom(r: { title: string; place?: string }): string {
  return [r.title, placeName(r.place)].filter(Boolean).join(' · ');
}

/** "SMHUB radio 1 · Living room · 23 devices · channel 20": what a network's card and page say under its name; its radio when the name does not say it already, and the radio's room. */
export function netFacts(n: Net, count: number): string {
  const radio = n.net.radios?.[0];
  return [
    netName(n) === plainName(n) ? radio && radioWithRoom(radio) : radio && placeName(radio.place),
    t('net.devices', { count }),
    n.net.channel !== undefined ? t('net.channel', { channel: n.net.channel }) : undefined,
  ]
    .filter(Boolean)
    .join(' · ');
}

/**
 * The conversation that sets up the first network of this kind: a module's
 * whose `purpose` is `network`, for a module that runs; and the modules
 * that would have to be turned on first when none of them runs (an
 * administrator turns them on, as "Add a device" does). Undefined when
 * neither is there, or the person may not start it (in a building a
 * flat's people set no networks up).
 */
export function firstNetwork(kind: string, list = modules.value ?? []): { m: Module; f: ModuleFlow } | { off: Module[] } | undefined {
  for (const m of modulesFor(kind, list).filter(ready)) {
    const f = flowsFor(m, kind, 'network')[0];
    if (f) return { m, f };
  }
  const flat = building.value && !runs('configure');
  const mods = modulesFor(kind, list);
  const off = mods.filter(mayTurnOn);
  // A module that runs and offers nothing to set up (or one that is starting or failing) is not turned on.
  if (flat || !off.length || mods.some(ready) || !runs('configure')) return undefined;
  return { off };
}

/** The conversation that sets up another network of this kind, of a module that runs: none for Bluetooth, whose conversation chooses what listens to its one network. */
export function anotherNetwork(kind: string, list = modules.value ?? []): { m: Module; f: ModuleFlow } | undefined {
  // Thread is no way of adding a device (its devices are added as Matter devices), but its
  // networks are set up the same way.
  if (kind === 'bluetooth' || !(isHow(kind) || kind === 'thread')) return undefined;
  for (const m of modulesFor(kind, list).filter(ready)) {
    const f = flowsFor(m, kind, 'network')[0];
    if (f) return { m, f };
  }
  return undefined;
}

/**
 * Turns on the modules of HomeSM's own that are off, for an administrator,
 * and waits until each runs (at most 15 s). Answers the ones it turned on. A
 * program of the administrator's own is never among them ([`mayTurnOn`]).
 */
export async function turnOn(list: Module[], noUndo = true): Promise<Module[]> {
  const off = list.filter(mayTurnOn);
  const done: Module[] = [];
  for (const m of off) {
    try {
      const saved = await api.patchModule(m.id, true, noUndo);
      modules.value = (modules.peek() ?? []).map((x) => (x.id === saved.id ? saved : x));
      done.push(saved);
    } catch {
      /* the page says what could not be turned on */
    }
  }
  await whenReady(done.map((m) => m.id));
  return done;
}

/** Resolves once every one of these modules runs (as the `modules` topic tells), or after `ms`. */
export function whenReady(ids: string[], ms = 15_000): Promise<void> {
  return new Promise((resolve) => {
    let stop: (() => void) | undefined;
    let over = false;
    const end = () => {
      if (over) return;
      over = true;
      clearTimeout(timer);
      resolve();
      queueMicrotask(() => stop?.());
    };
    const timer = setTimeout(end, ms);
    stop = effect(() => {
      const list = modules.value ?? [];
      if (ids.every((id) => list.some((m) => m.id === id && ready(m)))) end();
    });
    if (over) stop();
  });
}

export const current = (id: string) => (modules.peek() ?? []).find((m) => m.id === id);
