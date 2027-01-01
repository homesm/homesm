// This machine's own connections to the home's network: Settings ›
// Connection ("How this hub connects"), a row for each cable port and Wi-Fi
// adapter the core finds ("Cable (Ethernet) · Connected · 192.168.1.72 ·
// 100 Mbit/s", "Wi-Fi · Not connected · Not joined to a Wi-Fi network");
// and a page for each (/settings/connection/<name>): its Wi-Fi network and
// signal or its speed, its addresses, its hardware address, and the devices
// HomeSM reaches over the home's network. Read when shown (GET
// /system/interfaces): nothing is watched, and HomeSM never changes them.
// The Networks page is for the devices' networks and does not show them.
// Below them, a card for each connection tool whose module is installed:
// Tailscale (the machine on a tailnet), WireGuard VPN (a tunnel to the
// person's own WireGuard server) and Dynamic DNS (a name that points at the
// home's internet address), each turned on and off and set up here
// (ConnectionTools).
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { api } from '../api/client';
import type { Device, Module, ModuleNetwork, NetworkInterface } from '../api/types';
import { Icon, type IconName } from '../kit/icons';
import { Button, Card, Empty, LinkButton, PageHead, Pill, Switch, type Tone } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { kindIcon } from '../home/model';
import { errorText } from '../state/errors';
import { devices, modules, useTopics } from '../state/live';
import { may, system } from '../state/system';
import { toast } from '../state/toasts';
import { compare, quantity } from '../text/format';
import { t, tx } from '../text/t';
import { connectsOf, stateName, stateTone } from './add/connect';
import '../styles/pages.css';

/** The dialog of a module's conversation, loaded when one is started. */
const SetupFlow = lazyPart(() => import('./SetupFlow').then((m) => m.SetupFlow));

type Iface = NetworkInterface;

/** This machine's interfaces, asked for when the page opens: undefined while asked, none when there are none or they may not be seen. */
export function useInterfaces(): Iface[] | undefined {
  const allowed = may('configure');
  const [list, setList] = useState<Iface[] | undefined>(allowed ? undefined : []);
  useEffect(() => {
    if (!allowed) return;
    let live = true;
    api.interfaces().then(
      (l) => live && setList(l),
      () => live && setList([]),
    );
    return () => {
      live = false;
    };
  }, [allowed]);
  return list;
}

const kindName = (i: Iface) => (i.type === 'wifi' ? t('net.wifi') : i.type === 'mobile' ? t('net.mobile') : t('net.cable'));

/** "Cable (Ethernet)", with the system's name after it when the machine has two of a kind: "Cable (Ethernet) · enp3s0". */
export function ifaceName(i: Iface, all: Iface[]): string {
  return all.filter((x) => x.type === i.type).length > 1 ? `${kindName(i)} · ${i.name}` : kindName(i);
}

function stateWords(i: Iface): string {
  switch (i.state) {
    case 'connected':
      return t('net.link.connected');
    case 'off':
      return t('net.link.off');
    default:
      return t('net.link.not_connected');
  }
}

const tone = (i: Iface): Tone => (i.state === 'connected' ? 'ok' : 'neutral');

const isV6 = (a: string) => a.includes(':');
const linkLocal = (a: string) => /^fe[89ab]/i.test(a);

/** The address people recognise: the first IPv4 one, else the first IPv6 one beyond the local link. */
const mainAddress = (i: Iface) => i.addresses?.find((a) => !isV6(a.address))?.address ?? i.addresses?.find((a) => !linkLocal(a.address))?.address;

const speed = (mbps: number) => quantity(mbps * 1e6, 'bit_per_second', 0);

type Level = 'good' | 'fair' | 'weak';
const level = (dbm: number): Level => (dbm >= -65 ? 'good' : dbm >= -75 ? 'fair' : 'weak');

function signalLine(dbm: number): string {
  switch (level(dbm)) {
    case 'good':
      return t('net.signal_line.good');
    case 'fair':
      return t('net.signal_line.fair');
    default:
      return t('net.signal_line.weak');
  }
}

function signalWords(dbm: number): string {
  const words = level(dbm) === 'good' ? t('net.signal.good') : level(dbm) === 'fair' ? t('net.signal.fair') : t('net.signal.weak');
  return t('net.signal_value', { level: words, dbm: quantity(dbm, 'dbm', 0) });
}

/** A card's line: the address and speed, the Wi-Fi network and its signal, or why it is not connected. */
export function ifaceFacts(i: Iface): string {
  if (i.state === 'no_cable') return t('net.no_cable');
  if (i.state === 'off') return t('net.off_text');
  if (i.state === 'not_connected') return i.type === 'wifi' ? t('net.wifi_none') : i.type === 'mobile' ? t('net.mobile_none') : t('net.cable_waiting');
  const w = i.wifi;
  const parts =
    i.type === 'wifi' && (w?.ssid || w?.signal_dbm !== undefined || w?.access_point)
      ? [w?.access_point ? t('net.access_point') : undefined, w?.ssid, w?.signal_dbm !== undefined ? signalLine(w.signal_dbm) : undefined]
      : [mainAddress(i), i.speed_mbps ? speed(i.speed_mbps) : undefined];
  return parts.filter(Boolean).join(' · ') || t('net.no_address');
}

const href = (i: Iface) => `/settings/connection/${encodeURIComponent(i.name)}`;

/** "How this hub connects", or "How this computer connects" off an SMHUB. */
export const machineTitle = () => (/smhub/i.test(system.value?.machine.model ?? '') ? t('net.machine_hub') : t('net.machine_computer'));

/** Settings › Connection: how this machine connects to the home's network, a row for each of its cable ports and Wi-Fi adapters. */
export function ConnectionSection() {
  const list = useInterfaces();
  return (
    <Card title={machineTitle()}>
      <p class="muted small">{t('net.machine_text')}</p>
      {!list ? (
        <div aria-busy="true" />
      ) : !list.length ? (
        <p class="muted">{t('net.machine_nothing')}</p>
      ) : (
        <div class="list">
          {list.map((i) => (
            <Link key={i.name} href={href(i)} class="row row-link">
              <span class="row-icon">
                <Icon name={i.type === 'wifi' ? 'wifi' : i.type === 'mobile' ? 'signal' : 'ethernet'} size={18} />
              </span>
              <span class="row-text">
                <span class="row-title">{ifaceName(i, list)}</span>
                <span class="row-sub">{ifaceFacts(i)}</span>
              </span>
              <Pill tone={tone(i)}>{stateWords(i)}</Pill>
              <Icon name="right" size={16} class="row-chevron" />
            </Link>
          ))}
        </div>
      )}
      <p class="muted small">{t('net.machine_where')}</p>
    </Card>
  );
}

type Flow = { id: string; title: string };
type ToolModule = Module & { setup_flows?: Flow[] };

/** Tailscale's main button: "Connect to a tailnet" while the machine is not on its tailnet (waiting for someone to sign
 * it in, logged out, the sign-in refused). Its module offers every conversation once it has a node, so the
 * conversations tell nothing of this. */
const untilRunning = (net: ModuleNetwork | undefined) => net?.state !== 'running';

/** WireGuard VPN's and Dynamic DNS's: "Set up" while the network offers no "settings" conversation: the tool is not
 * set up, its settings cannot be read, or a key or token is missing (none after a restore from another machine, or
 * this machine's own given for other settings), when the module offers Set up and Forget alone. Otherwise it has no
 * main button, whether its network runs or failed (a server that stopped answering, a provider's refusal): its line
 * says what to do. */
const whileNoSettings = (_net: ModuleNetwork | undefined, ids: string[]) => !ids.includes('settings');

/** A connection tool a module brings to this page: the module, the network
 * it lists for it (a network without a type), and the card's own words. */
interface Tool {
  id: string;
  net: string;
  icon: IconName;
  title: () => string;
  /** What it is for, in a person's words. */
  text: () => string;
  /** The row's title, above the network's line. */
  row: () => string;
  /** The line while it is off, said to an administrator. */
  off: () => string;
  /** The state while it runs: its network up, and not up. */
  up: () => string;
  down: () => string;
  /** Whom it is for, before the link to its figures. */
  where: () => string;
  /** Whether its "connect" conversation is the main button, by its network and the conversations that offers now. */
  leads: (net: ModuleNetwork | undefined, ids: string[]) => boolean;
}

/** The connection tools, in the order the page shows them. */
export const TOOLS: Tool[] = [
  {
    id: 'tailscale',
    net: 'tailnet',
    icon: 'globe',
    title: () => t('ts.title'),
    text: () => t('ts.text'),
    row: () => t('ts.row'),
    // Names the button as it reads.
    off: () => t('ts.off_line', { button: t('conn.flow.tailscale.connect') }),
    up: () => t('conn.connected'),
    down: () => t('conn.not_connected'),
    where: () => t('ts.where'),
    leads: untilRunning,
  },
  {
    id: 'wireguard',
    net: 'tunnel',
    icon: 'tunnel',
    title: () => t('wg.title'),
    text: () => t('wg.text'),
    row: () => t('wg.row'),
    off: () => t('conn.off_line'),
    up: () => t('conn.connected'),
    down: () => t('conn.not_connected'),
    where: () => t('wg.where'),
    leads: whileNoSettings,
  },
  {
    id: 'ddns',
    net: 'name',
    icon: 'signpost',
    title: () => t('ddns.title'),
    text: () => t('ddns.text'),
    row: () => t('ddns.row'),
    off: () => t('conn.off_line'),
    up: () => t('ddns.up'),
    down: () => t('ddns.down'),
    where: () => t('ddns.where'),
    leads: whileNoSettings,
  },
];

/** Settings › Connection, below this machine's own connections: a card for
 * each connection tool whose module the core lists (its program installed);
 * one it does not list has none. */
export function ConnectionTools() {
  useTopics('modules');
  const all = modules.value ?? [];
  return (
    <>
      {TOOLS.map((tool) => {
        const m = all.find((x) => x.id === tool.id) as ToolModule | undefined;
        return m ? <ToolCard key={tool.id} tool={tool} m={m} /> : null;
      })}
    </>
  );
}

/** A conversation's title on its button and its dialog: the UI's own words for the known conversations of the three tools
 * (`conn.flow.<module>.<id>`), in the person's language; else the module's title, else its id. */
const flowTitle = (tool: string, id: string, m: ToolModule) => tx(`conn.flow.${tool}.${id}`, m.setup_flows?.find((f) => f.id === id)?.title ?? id);

/** A connection tool's card: its state and the line of its network (the
 * machine on a tailnet, the tunnel to a WireGuard server, the name that
 * points at the home), or why the module does not run, in the core's words;
 * turning it on and off, for administrators; and the conversations its
 * network offers now, in the module's order and with the UI's own titles,
 * for people who may change settings, its "connect" conversation the main
 * one by the tool's rule (Tool.leads). Its figures, messages and restart
 * stay in Settings › Advanced. */
function ToolCard({ tool, m }: { tool: Tool; m: ToolModule }) {
  const [flow, setFlow] = useState<Flow | null>(null);
  const [busy, setBusy] = useState(false);
  const title = tool.title();
  const admin = may('administer');
  const net = m.networks?.find((n) => n.id === tool.net) ?? m.networks?.find((n) => !n.type);
  // Running and on: right after it is turned off it still says running while it stops.
  const running = m.enabled && (m.state === 'running' || m.state === 'degraded');
  // The conversations its network offers now, in the module's order.
  const ids = net?.setup ?? m.setup ?? [];
  const offered: Flow[] = running && may('configure') ? ids.map((id) => ({ id, title: flowTitle(tool.id, id, m) })) : [];
  // Its "connect" conversation is the main button by the tool's own rule (Tool.leads); no other one ever is.
  const main = (f: Flow) => f.id === 'connect' && tool.leads(net, ids);
  // Off; its network up or not while it runs; else the module's state.
  const [word, tone]: [string, Tone] = !m.enabled
    ? [t('modules.state.stopped'), 'neutral']
    : running && net?.state === 'running'
      ? [tool.up(), 'ok']
      : running && (!net || net.state === 'stopped')
        ? [tool.down(), 'neutral']
        : running && net
          ? [stateName(net.state), stateTone(net.state) as Tone]
          : [tx(`modules.state.${m.state}`, m.state), m.state === 'starting' ? 'info' : m.state === 'stopped' ? 'neutral' : 'danger'];
  const line = !m.enabled ? (admin ? tool.off() : t('conn.off_line_ask')) : running ? net?.detail ?? m.detail : m.detail ?? tx(`modules.state.${m.state}`, m.state);
  const turn = async (on: boolean) => {
    setBusy(true);
    try {
      const saved = await api.patchModule(m.id, on);
      modules.value = (modules.peek() ?? []).map((x) => (x.id === saved.id ? saved : x));
    } catch (e) {
      toast({ tone: 'warn', text: t('modules.change_failed', { name: title }), detail: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  // The card's title names its region and describes each of its buttons: two tools both offer "Settings" and "Forget",
  // and a screen reader's list of buttons says which tool each is for.
  const titleId = `tool-${tool.id}`;
  return (
    <Card title={title} titleId={titleId} actions={<Pill tone={tone}>{word}</Pill>}>
      <p class="muted small">{tool.text()}</p>
      <div class="list">
        <div class="row">
          <span class="row-icon">
            <Icon name={tool.icon} size={18} />
          </span>
          <span class="row-text">
            <span class="row-title">{tool.row()}</span>
            {line && <span class="row-sub">{line}</span>}
          </span>
          {admin && <Switch checked={m.enabled} pending={busy} onChange={(v) => void turn(v)} label={t('modules.enabled', { name: title })} />}
        </div>
      </div>
      {offered.length > 0 && (
        <div class="cluster">
          {offered.map((f) => (
            <Button key={f.id} size="sm" icon="wand" variant={main(f) ? 'primary' : 'secondary'} aria-describedby={titleId} onClick={() => setFlow(f)}>
              {f.title}
            </Button>
          ))}
        </div>
      )}
      <p class="muted small">
        {tool.where()} <Link href="/settings/technical">{`${t('nav.settings')} › ${t('settings.technical')}`}</Link>
      </p>
      {/* Its end leaves the person here: the main button closes the dialog. */}
      {flow && <SetupFlow module={m.id} flow={flow.id} network={net?.id} title={flow.title} stay onClose={() => setFlow(null)} />}
    </Card>
  );
}

/** The home's devices that HomeSM reaches over its network: those of the modules that connect over Wi-Fi or cable. */
function lanDevices(all: Device[]): Device[] {
  const lan = new Set((modules.value ?? []).filter((m) => connectsOf(m).includes('lan')).map((m) => m.id));
  return all.filter((d) => lan.has(d.module)).sort((a, b) => compare(a.name, b.name));
}

function Addresses({ list }: { list: NonNullable<Iface['addresses']> }) {
  return (
    <dd class="mono">
      {list.map((a) => (
        <div key={a.address} title={`${a.address}/${a.prefix}`}>
          {a.address}
        </div>
      ))}
    </dd>
  );
}

/** A connection's page (`/settings/connection/<name>`). */
export function ConnectionPage({ params }: { params: { name: string } }) {
  useTopics('modules', 'devices');
  const list = useInterfaces();
  const name = decodeURIComponent(params.name);
  if (!list) return <div class="page" aria-busy="true" />;
  const i = list.find((x) => x.name === name);
  if (!i)
    return (
      <div class="page">
        <PageHead title={machineTitle()} back="/settings/connection" />
        <Empty icon="search" title={t('net.gone')} action={<LinkButton href="/settings/connection">{machineTitle()}</LinkButton>} />
      </div>
    );
  const v4 = (i.addresses ?? []).filter((a) => !isV6(a.address));
  const v6 = (i.addresses ?? []).filter((a) => isV6(a.address));
  const lan = lanDevices(devices.value ?? []);
  const w = i.wifi;
  return (
    <div class="page">
      <PageHead title={ifaceName(i, list)} sub={ifaceFacts(i)} back="/settings/connection" />
      <div class="device-grid">
        <div class="stack">
          <Card title={t('net.state')} actions={<Pill tone={tone(i)}>{stateWords(i)}</Pill>}>
            <dl class="kv">
              {w?.ssid && (
                <>
                  <dt>{w.access_point ? t('net.access_point') : t('net.wifi_name')}</dt>
                  <dd>{w.ssid}</dd>
                </>
              )}
              {w?.signal_dbm !== undefined && (
                <>
                  <dt>{t('net.signal')}</dt>
                  <dd>{signalWords(w.signal_dbm)}</dd>
                </>
              )}
              {i.speed_mbps !== undefined && (
                <>
                  <dt>{t('net.speed')}</dt>
                  <dd>{speed(i.speed_mbps)}</dd>
                </>
              )}
              {v4.length > 0 && (
                <>
                  <dt>{t('net.ipv4')}</dt>
                  <Addresses list={v4} />
                </>
              )}
              {v6.length > 0 && (
                <>
                  <dt>{t('net.ipv6')}</dt>
                  <Addresses list={v6} />
                </>
              )}
              {i.mac && (
                <>
                  <dt>{t('net.mac')}</dt>
                  <dd class="mono">{i.mac}</dd>
                </>
              )}
              <dt>{t('net.system_name')}</dt>
              <dd class="mono">{i.name}</dd>
            </dl>
            <p class="muted small">{t('net.where')}</p>
          </Card>
        </div>
        <div class="stack">
          <Card title={t('net.lan_devices', { count: lan.length })}>
            <p class="muted small">{t('net.lan_devices_text')}</p>
            {!lan.length ? (
              <p class="muted">{t('net.lan_none')}</p>
            ) : (
              <div class="list">
                {lan.map((d) => (
                  <Link key={d.id} href={`/device/${d.id}`} class="row row-link">
                    <span class="row-icon">
                      <Icon name={kindIcon(d.kind, d.parts[0])} size={18} />
                    </span>
                    <span class="row-text">
                      <span class="row-title">{d.name}</span>
                      <span class="row-sub">{[d.maker, d.model].filter(Boolean).join(' ')}</span>
                    </span>
                    {d.availability === 'offline' && <Pill tone="warn">{t('quality.offline')}</Pill>}
                    <Icon name="right" size={16} class="row-chevron" />
                  </Link>
                ))}
              </div>
            )}
          </Card>
        </div>
      </div>
    </div>
  );
}
