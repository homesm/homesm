// A network on the plan (Zigbee, Z-Wave, Thread, Bluetooth, or the Wi-Fi):
// from where it starts, a line to each of its devices on this floor, coloured
// by the signal that device last reported (RSSI and LQI from `signal`, judged
// by the kind of network): green, amber, red; "n/a" for one that has reported
// none; dotted and marked as disconnected for one that does not answer. A
// radio network starts at its radio, or the device that has it; one whose
// radio is no device of its own (a USB stick, the machine's Bluetooth) at the
// machine that runs HomeSM, when it is placed. The Wi-Fi is the devices that
// report a signal and are on no module's network, each from the network hub
// (router or access point) nearest to it on the plan. The lines say "on this
// network, with this signal", not the way each frame takes. A network whose
// module reads its map (`map`) is drawn as its devices said they hear each
// other once the map is read: a line for each pair, by the worse of the two
// link qualities, from the radio to the routers and on to the devices they
// serve.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { Device, Module, NetworkMap } from '../api/types';
import { has } from '../home/model';
import { networkKind } from '../pages/add/connect';
import { errorText } from '../state/errors';
import { modules, operations } from '../state/live';
import { shown } from '../state/commands';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import type { Plan, PlanItem } from './model';

/** The Wi-Fi, shown as a network. */
export const WIFI = 'wifi';

/** Whether a device is shown on the Wi-Fi: it reports its signal and is on no module's network. */
const onWifi = (d: Device) => !d.network && !d.part_of && d.parts.some((p) => has(p, 'signal'));

/** Whether a device belongs to the network shown. */
export const member = (d: Device, net: string) => (net === WIFI ? onWifi(d) : d.network === net);

/** The kind of a network: its module's type for it (zigbee, zwave, thread, bluetooth, …), or wifi. */
function kindOf(net: string): string | undefined {
  if (net === WIFI) return WIFI;
  for (const m of (modules.value ?? []) as Module[]) for (const n of m.networks ?? []) if (n.id === net) return networkKind(m, n) ?? m.id;
  return undefined;
}

/** Whether a network's radios are reached over the network (a coordinator at an address), not plugged into this machine. */
function remoteRadios(net: string): boolean {
  for (const m of (modules.value ?? []) as Module[])
    for (const n of m.networks ?? []) if (n.id === net) return (n.radios ?? []).some((r) => /\d{1,3}(\.\d{1,3}){3}|:\d{2,5}\b/.test(r.title ?? ''));
  return false;
}

/** The network a device is on, or the one a radio of it runs. */
export function networkOf(d: Device, all: Map<string, Device>): string | undefined {
  if (d.network) return d.network;
  return radioNetwork(d) ?? (d.part_of ? undefined : [...all.values()].filter((x) => x.part_of === d.id).map(radioNetwork).find(Boolean)) ?? (onWifi(d) ? WIFI : undefined);
}

/** A radio's network: the module's network whose radio has its name (`Network.radios[].title`, "SMHUB radio 1 (TI CC2652P)"). */
function radioNetwork(d: Device): string | undefined {
  if (!d.parts.some((p) => has(p, 'network_radio'))) return undefined;
  for (const m of (modules.value ?? []) as Module[]) {
    for (const n of m.networks ?? []) {
      if ((n.radios ?? []).some((r) => r.title === d.name || r.title?.startsWith(`${d.name} (`))) return n.id;
    }
  }
  return undefined;
}

/** Where a radio network starts on this plan: the placed radio (or the device
 * that has it) that runs it; else, for a radio plugged into this machine, the
 * machine when it is placed. The Wi-Fi has none of its own (`hubsOn`). */
export function coordinatorOn(plan: Plan, net: string, all: Map<string, Device>): { x: number; y: number; device?: string } | undefined {
  if (net === WIFI) return undefined;
  for (const it of plan.items) {
    const d = all.get(it.device);
    if (!d) continue;
    const runs = radioNetwork(d) === net || [...all.values()].some((x) => x.part_of === d.id && radioNetwork(x) === net);
    if (runs) return it;
  }
  if (remoteRadios(net)) return undefined;
  return plan.items.find((it) => all.get(it.device)?.module === 'machine');
}

/** The network hubs (routers, access points) on this plan, for the Wi-Fi. */
const hubsOn = (plan: Plan) => plan.furniture.filter((f) => f.kind === 'hub');

/** Where a device's line starts: the network's start, or for the Wi-Fi the network hub nearest to it. */
function startFor(plan: Plan, net: string, at: { x: number; y: number }, start: { x: number; y: number } | undefined) {
  if (net !== WIFI) return start;
  let best: { x: number; y: number } | undefined;
  let far = Infinity;
  for (const h of hubsOn(plan)) {
    const d = (h.x - at.x) ** 2 + (h.y - at.y) ** 2;
    if (d < far) [best, far] = [h, d];
  }
  return best;
}

/** A device's last signal: its strength (dBm) and quality (%), when it reported them. */
function signalOf(d: Device): { rssi?: number; lqi?: number } {
  const p = d.parts.find((x) => has(x, 'signal'));
  if (!p) return {};
  const rssi = shown(d.id, p.id, 'signal', 'strength').data;
  const lqi = shown(d.id, p.id, 'signal', 'quality').data;
  return { rssi: typeof rssi === 'number' ? rssi : undefined, lqi: typeof lqi === 'number' ? lqi : undefined };
}

/** Good, fair and weak signal strengths (dBm) by kind of network: Wi-Fi wants a stronger signal than the mesh radios. */
const RSSI: Record<string, [number, number]> = { wifi: [-60, -72], zwave: [-75, -88] };
const RSSI_OTHER: [number, number] = [-70, -85];

function tone(s: { rssi?: number; lqi?: number }, kind?: string): 'good' | 'fair' | 'weak' | 'none' {
  if (s.lqi !== undefined) return s.lqi >= 60 ? 'good' : s.lqi >= 30 ? 'fair' : 'weak';
  const [good, fair] = RSSI[kind ?? ''] ?? RSSI_OTHER;
  if (s.rssi !== undefined) return s.rssi >= good ? 'good' : s.rssi >= fair ? 'fair' : 'weak';
  return 'none';
}

/** The module of a network, and whether it reads the network's map. */
function moduleOf(net: string): { module: string; map: boolean } | undefined {
  for (const m of (modules.value ?? []) as Module[]) {
    const n = (m.networks ?? []).find((x) => x.id === net);
    if (n) return { module: m.id, map: !!(n as { map?: boolean }).map };
  }
  return undefined;
}

/** A network's map as last read, and reading it again: `undefined` while it is asked for, null when none was read. */
export function useNetworkMap(net: string | null) {
  const of = net && net !== WIFI ? moduleOf(net) : undefined;
  const [map, setMap] = useState<NetworkMap | null | undefined>(undefined);
  const [op, setOp] = useState<string | null>(null);
  const load = () => {
    if (!net || !of?.map) return setMap(null);
    api.networkMap(of.module, net).then(setMap, () => setMap(null));
  };
  useEffect(load, [net, of?.module, of?.map]);
  // The read is done once its operation is; then the new map is read.
  const state = op ? operations.value.get(op)?.state : undefined;
  useEffect(() => {
    if (!op || !state || state === 'running' || state === 'queued') return;
    setOp(null);
    if (state === 'done') load();
    else toast({ tone: 'warn', text: t('plan.map_failed'), detail: operations.value.get(op)?.error ?? undefined });
  }, [op, state]);
  const read = async () => {
    if (!net || !of) return;
    try {
      const o = await api.readNetworkMap(of.module, net);
      setOp(o.id);
    } catch (e) {
      toast({ tone: 'warn', text: t('plan.map_failed'), detail: errorText(e) });
    }
  };
  return { map, readable: !!of?.map, reading: !!op, read };
}

/** Where a map's end is on this plan: a device placed (or the gateway it is built into), or the network's radio. */
function placeOf(plan: Plan, net: string, all: Map<string, Device>, end: { device?: string; radio?: string }): PlanItem | { x: number; y: number } | undefined {
  if (end.radio) return coordinatorOn(plan, net, all);
  if (!end.device) return undefined;
  const d = all.get(end.device);
  const ids = [end.device, d?.part_of].filter(Boolean) as string[];
  return plan.items.find((it) => ids.includes(it.device));
}

/** The pairs of a map whose two ends are on this plan, each with the worse of its link qualities. */
function meshPairs(plan: Plan, net: string, all: Map<string, Device>, map: NetworkMap) {
  const pairs = new Map<string, { a: { x: number; y: number }; b: { x: number; y: number }; lqi?: number; ends: string[] }>();
  const name = (e: { device?: string; radio?: string }) => (e.radio ? `r:${e.radio}` : `d:${e.device}`);
  for (const l of map.links) {
    const a = placeOf(plan, net, all, l.from);
    const b = placeOf(plan, net, all, l.to);
    if (!a || !b || (a.x === b.x && a.y === b.y)) continue;
    const ends = [name(l.from), name(l.to)].sort();
    const key = ends.join('|');
    const had = pairs.get(key);
    const lqi = l.lqi ?? undefined;
    if (!had) pairs.set(key, { a, b, lqi, ends });
    else if (lqi !== undefined && (had.lqi === undefined || lqi < had.lqi)) had.lqi = lqi;
  }
  return [...pairs.values()];
}

/** The lines of a network from where it starts, with each device's signal
 * halfway; with no start on this floor, each device's signal by it. With a
 * map read, the lines of who hears whom instead. */
export function NetworkLines({ plan, net, all, s, map }: { plan: Plan; net: string; all: Map<string, Device>; s: number; map?: NetworkMap | null }) {
  if (map && map.links.length) return <MeshLines plan={plan} net={net} all={all} s={s} map={map} />;
  const start = coordinatorOn(plan, net, all);
  const kind = kindOf(net);
  return (
    <g class="plan-net" pointer-events="none">
      {plan.items.map((it) => {
        const d = all.get(it.device);
        if (!d || it === start || !member(d, net)) return null;
        const hub = startFor(plan, net, it, start);
        const off = d.availability === 'offline' || d.availability === 'unknown';
        const sig = signalOf(d);
        const tn = off ? 'off' : tone(sig, kind);
        const said = off ? t('plan.net_off') : sig.lqi !== undefined ? `${Math.round(sig.lqi)} %` : sig.rssi !== undefined ? `${Math.round(sig.rssi)} dBm` : t('plan.net_na');
        if (!hub) {
          return (
            <g key={it.device} class={`plan-net-line is-${tn}`}>
              <text x={it.x} y={it.y - 26 * s} font-size={10.5 * s} stroke-width={3.5 * s}>
                {said}
              </text>
            </g>
          );
        }
        return (
          <g key={it.device} class={`plan-net-line is-${tn}`}>
            <line x1={hub.x} y1={hub.y} x2={it.x} y2={it.y} stroke-width={2 * s} stroke-dasharray={off ? `${5 * s} ${5 * s}` : tn === 'none' ? `${2 * s} ${4 * s}` : undefined} />
            <text x={(it.x + hub.x) / 2} y={(it.y + hub.y) / 2} font-size={10.5 * s} stroke-width={3.5 * s}>
              {said}
            </text>
          </g>
        );
      })}
    </g>
  );
}

/** A map's lines: each pair that hears each other, coloured by the worse link quality, with it halfway. */
function MeshLines({ plan, net, all, s, map }: { plan: Plan; net: string; all: Map<string, Device>; s: number; map: NetworkMap }) {
  return (
    <g class="plan-net" pointer-events="none">
      {meshPairs(plan, net, all, map).map((p) => {
        const q = p.lqi === undefined ? undefined : (p.lqi * 100) / 255;
        const tn = tone({ lqi: q });
        return (
          <g key={p.ends.join('|')} class={`plan-net-line is-${tn}`}>
            <line x1={p.a.x} y1={p.a.y} x2={p.b.x} y2={p.b.y} stroke-width={2 * s} stroke-dasharray={tn === 'none' ? `${2 * s} ${4 * s}` : undefined} />
            <text x={(p.a.x + p.b.x) / 2} y={(p.a.y + p.b.y) / 2} font-size={10.5 * s} stroke-width={3.5 * s}>
              {q === undefined ? t('plan.net_na') : `${Math.round(q)} %`}
            </text>
          </g>
        );
      })}
    </g>
  );
}

/** What the bar says of a network: how many of its devices are on this floor and elsewhere, and whether it starts on this floor. */
export function networkCount(plan: Plan, net: string, all: Map<string, Device>): { wifi: boolean; here: number; elsewhere: number; hub: boolean } {
  const on = [...all.values()].filter((d) => member(d, net));
  const placed = new Set(plan.items.map((i) => i.device));
  const here = on.filter((d) => placed.has(d.id)).length;
  const wifi = net === WIFI;
  return { wifi, here, elsewhere: on.length - here, hub: wifi ? hubsOn(plan).length > 0 : !!coordinatorOn(plan, net, all) };
}
