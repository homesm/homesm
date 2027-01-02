// Modules, the technical view under Settings › Advanced: how each module
// runs, for when something does not work. One row each (what it connects,
// its state, its memory, on and off), switched-on ones first; opening a row
// shows its figures, its networks and radios, its last lines, restarting it,
// a pairing window, and the conversations offered nowhere else. A program of
// the administrator's own (a developer module) carries a label of its own
// before its name, and its opened row says what such a program can do. A search over
// the list finds a module by its name, the makers and services it connects
// and what its row says. Adding
// devices is "Add a device" (pages/add/), setting up a kind of network is
// the Networks page, which a module that runs one links to.
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api } from '../api/client';
import type { Module, Operation } from '../api/types';
import { Icon, type IconName } from '../kit/icons';
import { Button, Empty, LinkButton, Meter, PageHead, Pill, Switch, TextField, cx, type Tone } from '../kit/kit';
import { errorText } from '../state/errors';
import { devices, modules, operations, upsertOperation, useTopics } from '../state/live';
import { technical } from '../state/menu';
import { may, system } from '../state/system';
import { toast } from '../state/toasts';
import { bytes, compare, duration, relative } from '../text/format';
import { t, tx } from '../text/t';
import { notOurs, OwnProgram, waitingText } from './OwnProgram';
import { itemPage } from './settings/MarketLabel';
import { SetupFlow } from './SetupFlow';
import { connectsOf, howName, isNetKind, stateName, stateTone } from './add/connect';
import '../styles/pages.css';

const STATE_TONE: Record<Module['state'], Tone> = {
  running: 'ok',
  starting: 'info',
  degraded: 'warn',
  failing: 'danger',
  stopped: 'neutral',
  stopped_after_failures: 'danger',
  incompatible: 'danger',
  // A program of the administrator's own that is away: HomeSM looks for it again, and counts no failure.
  waiting: 'info',
};

/** What each module connects, as a picture. */
const MODULE_ICONS: Record<string, IconName> = {
  bluetooth: 'signal',
  broadlink: 'broadcast',
  camera: 'eye',
  cast: 'broadcast',
  described: 'page',
  esphome: 'chip',
  homes: 'home',
  hub: 'chip',
  hue: 'light',
  matter: 'link',
  messages: 'bell',
  online: 'cloud',
  p1: 'meter',
  phones: 'phone',
  printer: 'page',
  shelly: 'plug',
  sim: 'sparkles',
  smlight: 'layers',
  solar: 'sun',
  tailscale: 'globe',
  wireguard: 'tunnel',
  ddns: 'signpost',
  tasmota: 'plug',
  thread: 'layers',
  tplink: 'plug',
  tuya: 'cloud',
  tv: 'monitor',
  upnp: 'speaker',
  unifi: 'wifi',
  fritz: 'globe',
  servers: 'layers',
  nettools: 'signal',
  charging: 'plug',
  wled: 'light',
  zigbee: 'layers',
  zwave: 'layers',
};

type Flow = { id: string; title: string; purpose?: string };
type ModuleWithFlows = Module & { setup_flows?: Flow[]; log?: string[] };

/** Set-up conversations that have a page of their own, by module and flow. */
const FLOW_PAGES: Record<string, string> = { 'described/describe': '/add/descriptions' };

/** The kinds of network a module runs (Networks shows each). */
const netKindsOf = (m: Module) => connectsOf(m).filter(isNetKind);

const onConnection = { href: '/settings/connection', label: () => t('conn.set_up_in', { where: `${t('nav.settings')} › ${t('settings.connection')}` }) };
/** Modules set up on a page of their own, which their row links to; `name` is the title that page gives it, in the person's language, said here too. */
const SET_UP_ON: Record<string, { href: string; label: () => string; name?: () => string }> = {
  tailscale: { ...onConnection, name: () => t('ts.title') },
  wireguard: { ...onConnection, name: () => t('wg.title') },
  ddns: { ...onConnection, name: () => t('ddns.title') },
};

/** A module's name as this page says it: a connection tool's as its card on Settings › Connection says it ("Dynamisches DNS"), else the module's own. */
const nameOf = (m: Pick<Module, 'id' | 'name'>) => SET_UP_ON[m.id]?.name?.() ?? m.name;

/** The conversations offered here: not one that adds devices ("Add a device"
 * has it), reconnects one (its page), sets up a kind of network or its
 * channel (Networks), or belongs to a module set up elsewhere (SET_UP_ON). */
function flowsHere(m: ModuleWithFlows): Flow[] {
  if (SET_UP_ON[m.id]) return [];
  const nets = netKindsOf(m).length > 0;
  const all: Flow[] = m.setup_flows?.length ? m.setup_flows : (m.setup ?? []).map((id) => ({ id, title: tx(`flow.title.${id}`, id.replace(/_/g, ' ')) }));
  return all.filter((f) => f.purpose !== 'add' && f.purpose !== 'reconnect' && !(nets && (f.purpose === 'network' || f.purpose === 'channel')));
}

function setModule(m: Module) {
  modules.value = (modules.peek() ?? []).map((x) => (x.id === m.id ? m : x));
}

async function setEnabled(m: Module, enabled: boolean) {
  const before = m;
  setModule({ ...m, enabled });
  try {
    const answer = await api.patchModule(m.id, enabled);
    // The module's state is the events': a module the core only connects to runs before this
    // answer is read, and the answer, made a moment earlier, would put "starting" over it.
    const now = (modules.peek() ?? []).find((x) => x.id === m.id);
    setModule(now ? { ...now, enabled: answer.enabled } : answer);
  } catch (e) {
    setModule(before);
    toast({ tone: 'warn', text: t('modules.change_failed', { name: nameOf(m) }), detail: errorText(e) });
  }
}

async function restart(m: Module) {
  try {
    upsertOperation(await api.restartModule(m.id));
    toast({ tone: 'info', text: t('modules.restarting', { name: nameOf(m) }) });
  } catch (e) {
    toast({ tone: 'warn', text: t('modules.change_failed', { name: nameOf(m) }), detail: errorText(e) });
  }
}

/** A pairing window: how long it stays open, and the devices that arrived meanwhile. */
function Pairing({ m }: { m: Module }) {
  const [op, setOp] = useState<Operation | null>(null);
  const [known, setKnown] = useState<Set<string>>(new Set());
  const [now, setNow] = useState(Date.now());
  const live = op ? operations.value.get(op.id) ?? op : null;
  const open = live && (live.state === 'running' || live.state === 'queued');
  useEffect(() => {
    if (!open) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [open]);
  const startIt = async () => {
    setKnown(new Set((devices.peek() ?? []).map((d) => d.id)));
    try {
      const o = await api.pairing(m.id, 'PT3M');
      upsertOperation(o);
      setOp(o);
    } catch (e) {
      toast({ tone: 'warn', text: t('modules.pairing_failed'), detail: errorText(e) });
    }
  };
  const found = op ? (devices.value ?? []).filter((d) => d.module === m.id && !known.has(d.id)) : [];
  const left = live ? Math.max(0, 180 - (now - Date.parse(live.started)) / 1000) : 0;
  return (
    <div class="stack-sm">
      {open ? (
        <div class="notice tone-info" role="status">
          <Icon name="wifi" />
          <div class="notice-body">
            <span>{t('modules.pairing_open', { left: duration(left) })}</span>
            <Meter value={180 - left} max={180} label={t('modules.pairing')} />
            <div>
              <Button size="sm" onClick={() => op && api.cancelOperation(op.id).catch(() => undefined)}>
                {t('modules.pairing_stop')}
              </Button>
            </div>
          </div>
        </div>
      ) : (
        <div>
          <Button size="sm" icon="wifi" onClick={startIt} disabled={!m.enabled || m.state !== 'running'}>
            {t('modules.pairing_start')}
          </Button>
        </div>
      )}
      {found.length > 0 && <p class="muted small">{t('modules.found', { names: found.map((d) => d.name).join(', ') })}</p>}
    </div>
  );
}

/** What a row says under the module's name: what it is doing, or, while off, what it connects. */
function lineOf(m: Module): string {
  if (m.app?.stopped) return t('modules.app_stopped');
  if (m.enabled && m.state === 'waiting' && m.waiting) return waitingText(m) ?? '';
  if (m.enabled && m.detail) return m.detail;
  if (m.enabled) return t('modules.devices_line', { count: m.devices ?? 0 });
  return (m.brands ?? []).slice(0, 4).join(', ');
}

/** Whether a module matches every word of a search: its name, the makers and
 * services it connects, the ways it connects and what its row says. */
function matches(m: Module, words: string[]): boolean {
  const text = [m.name, nameOf(m), m.id, ...(m.brands ?? []), ...connectsOf(m).map(howName), lineOf(m)].join(' ').toLocaleLowerCase();
  return words.every((w) => text.includes(w));
}

/** A module's figures, networks, last lines and what can be done with it. */
function ModuleMore({ m, onFlow }: { m: ModuleWithFlows; onFlow: (f: Flow) => void }) {
  const [, go] = useLocation();
  const mem = m.memory_bytes ?? 0;
  const cap = m.memory_cap_bytes ?? 0;
  const memTone: Tone | undefined = cap && mem / cap > 0.9 ? 'danger' : cap && mem / cap > 0.7 ? 'warn' : undefined;
  const flows = m.enabled && may('configure') ? flowsHere(m) : [];
  const kinds = netKindsOf(m);
  return (
    <div class="module-more">
      {lineOf(m) && <p class="module-line">{lineOf(m)}</p>}
      {m.developer && (
        <div class="notice tone-warn" role="note">
          <Icon name="info" />
          <div class="notice-body">
            <strong>{t('modules.developer_reads')}</strong>
            <span>{t('modules.developer_about')}</span>
          </div>
        </div>
      )}
      {m.app?.stopped?.reason && <p class="module-line">{t('market.withdrawn_reason', { reason: m.app.stopped.reason })}</p>}
      {m.enabled && (
        <div class="module-stats">
          <div class="stat">
            <span class="stat-label">{t('modules.memory')}</span>
            <span class="stat-value num">{!mem ? '–' : cap ? t('modules.memory_of', { used: bytes(mem), cap: bytes(cap) }) : bytes(mem)}</span>
            {cap > 0 && mem > 0 && <Meter value={mem} max={cap} label={t('modules.memory')} tone={memTone} />}
          </div>
          <div class="stat">
            <span class="stat-label">{t('modules.cpu')}</span>
            <span class="stat-value num">{m.cpu_seconds !== undefined ? duration(m.cpu_seconds) : '–'}</span>
          </div>
          <div class="stat">
            <span class="stat-label">{t('modules.restarts')}</span>
            <span class="stat-value num">{m.restarts ?? 0}</span>
          </div>
          <div class="stat">
            <span class="stat-label">{t('modules.devices')}</span>
            <span class="stat-value num">{m.devices ?? 0}</span>
          </div>
          {m.started && (
            <div class="stat">
              <span class="stat-label">{t('modules.started')}</span>
              <span class="stat-value">{relative(m.started)}</span>
            </div>
          )}
          {technical.value && m.version && (
            <div class="stat">
              <span class="stat-label">{t('modules.version')}</span>
              <span class="stat-value mono">{m.version}</span>
            </div>
          )}
        </div>
      )}
      {(m.networks ?? []).length > 0 && (
        <ul class="module-nets">
          {(m.networks ?? []).flatMap((n) => [
            <li class="module-net" key={n.id}>
              <span class="module-net-text">
                <span class="module-net-name">{n.title ?? n.id}</span>
                {n.detail && <span class="module-net-detail">{n.detail}</span>}
              </span>
              <Pill tone={stateTone(n.state)}>{stateName(n.state)}</Pill>
            </li>,
            ...(n.radios ?? []).map((r) => (
              <li class="module-net is-radio" key={`${n.id}/${r.id}`}>
                <span class="module-net-text">
                  <span class="module-net-name">{r.title}</span>
                  {r.detail && <span class="module-net-detail">{r.detail}</span>}
                </span>
                <Pill tone={stateTone(r.state)}>{stateName(r.state)}</Pill>
              </li>
            )),
          ])}
        </ul>
      )}
      {m.log && m.log.length > 0 && (
        <details>
          <summary>{t('modules.log')}</summary>
          <pre class="log">{m.log.join('\n')}</pre>
        </details>
      )}
      {(m.offers ?? []).includes('pairing') && kinds.length === 0 && m.enabled && may('configure') && <Pairing m={m} />}
      <div class="cluster">
        {m.app && may('administer') && (
          <LinkButton href={itemPage(m.app.item)} size="sm" icon="cart">
            {t('modules.app_open')}
          </LinkButton>
        )}
        {SET_UP_ON[m.id] && (
          <LinkButton href={SET_UP_ON[m.id]!.href} size="sm" icon="right">
            {SET_UP_ON[m.id]!.label()}
          </LinkButton>
        )}
        {kinds.map((k) => (
          <LinkButton key={k} href={`/settings/networks/${k}`} size="sm" icon="layers">
            {t('modules.in_networks', { kind: howName(k) })}
          </LinkButton>
        ))}
        {flows.map((f) => (
          <Button size="sm" key={f.id} icon="wand" onClick={() => (FLOW_PAGES[`${m.id}/${f.id}`] ? go(FLOW_PAGES[`${m.id}/${f.id}`]!) : onFlow(f))} disabled={m.state !== 'running' && !(FLOW_PAGES[`${m.id}/${f.id}`] && m.state === 'degraded')}>
            {f.title}
          </Button>
        ))}
        {may('administer') && m.enabled && (
          <Button size="sm" variant="quiet" icon="refresh" onClick={() => restart(m)}>
            {t('modules.restart')}
          </Button>
        )}
      </div>
    </div>
  );
}

function ModuleRow({ m, onFlow }: { m: ModuleWithFlows; onFlow: (f: Flow) => void }) {
  const [open, setOpen] = useState(false);
  const admin = may('administer');
  const mem = m.memory_bytes ?? 0;
  const line = lineOf(m);
  const more = `module-more-${m.id}`;
  const pill = m.app?.stopped ? <Pill tone="warn">{t('market.stopped')}</Pill> : <Pill tone={STATE_TONE[m.state]}>{tx(`modules.state.${m.state}`, m.state)}</Pill>;
  // A pill is never wrapped: below 600 px the long one of a program that is away stands under the name, on one line; every other state keeps its place beside it.
  const under = m.state === 'waiting';
  return (
    <li class={cx('module-row', open && 'is-open')}>
      <div class="module-row-head">
        <button type="button" class="module-row-main" aria-expanded={open} aria-controls={more} onClick={() => setOpen(!open)}>
          <span class="row-icon">
            <Icon name={MODULE_ICONS[m.id] ?? 'chip'} size={18} />
          </span>
          <span class="row-text">
            {/* Whose program it is stands before its name, which the program wrote itself. */}
            <OwnProgram m={m} />
            <span class="row-title">{nameOf(m)}</span>
            {under && <span class="module-state-under">{pill}</span>}
            {/* One line, cut, while the row is closed; opened, the whole of it stands below, at the row's full width. */}
            {line && !open && <span class="row-sub">{line}</span>}
          </span>
          {m.enabled && mem > 0 && <span class="module-row-mem num">{bytes(mem)}</span>}
          <span class={cx('module-state', under && 'has-under')}>{pill}</span>
          <Icon name={open ? 'up' : 'down'} size={16} class="row-chevron" />
        </button>
        {/* An app the home stopped cannot be turned on: its line says why. */}
        {admin && <Switch checked={m.enabled} disabled={!!m.app?.stopped && !m.enabled} onChange={(v) => setEnabled(m, v)} label={t('modules.enabled', { name: nameOf(m) })} />}
      </div>
      {open && (
        <div id={more}>
          <ModuleMore m={m} onFlow={onFlow} />
        </div>
      )}
    </li>
  );
}

/** In a demo, the modules a home of one's own has besides the simulated one: each by its name and what it connects (also on a page of Add a device). */
export function Catalogue({ list }: { list: Module[] }) {
  return (
    <section class="module-own-home" aria-labelledby="module-own-home">
      <h2 class="card-title" id="module-own-home">
        {t('modules.own_home')}
      </h2>
      <p class="muted small">{t('modules.own_home_text')}</p>
      <ul class="module-cards">
        {list.map((m) => {
          const makers = m.brands ?? [];
          return (
            <li key={m.id} class="module-card">
              <span class="row-icon">
                <Icon name={MODULE_ICONS[m.id] ?? 'chip'} size={18} />
              </span>
              <span class="row-text">
                <span class="row-title">{nameOf(m)}</span>
                {makers.length > 0 && <span class="module-makers">{makers.join(', ')}</span>}
              </span>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

/** Every module, one row each, those that are on first: Settings › Advanced, and its own page. */
export function ModulesList() {
  useTopics('modules', 'devices', 'operations');
  const [flow, setFlow] = useState<{ module: string; id: string; title: string } | null>(null);
  const [q, setQ] = useState('');
  const words = q.toLocaleLowerCase().split(/\s+/).filter(Boolean);
  // The module of other homes runs only while this home holds a link (Multihome); it is the core's to turn on.
  const all = (modules.value as ModuleWithFlows[] | undefined)
    ?.filter((m) => m.id !== 'homes' || m.enabled)
    // A program of the administrator's own and an app stand first, on or off: they are the rows that are not HomeSM's.
    .sort((a, b) => Number(!!b.developer) - Number(!!a.developer) || Number(notOurs(b)) - Number(notOurs(a)) || Number(b.enabled) - Number(a.enabled) || compare(nameOf(a), nameOf(b)));
  const found = all?.filter((m) => matches(m, words));
  const list = found?.filter((m) => m.available !== false);
  const others = found?.filter((m) => m.available === false) ?? [];
  // Programs of the administrator's own that were named at the start and not taken: told to administrators.
  const refused = system.value?.developer_refused ?? [];
  return (
    <>
      <p class="muted small">{t('modules.intro')}</p>
      {refused.length > 0 && (
        <div class="notice tone-warn" role="note">
          <Icon name="info" />
          <div class="notice-body">
            <strong>{t('modules.developer_refused')}</strong>
            <ul class="module-refused">
              {refused.map((r) => (
                <li key={`${r.id}/${r.reason}`}>{tx(`modules.developer_refused.${r.reason}`, r.id, { id: r.id })}</li>
              ))}
            </ul>
          </div>
        </div>
      )}
      {!!all?.length && <TextField label={t('modules.search')} value={q} onValue={setQ} type="search" class="module-search" />}
      {!list ? (
        <div aria-busy="true" />
      ) : !all?.length ? (
        <Empty icon="chip" title={t('modules.none')} />
      ) : !found?.length ? (
        <p class="muted">{t('modules.no_match', { text: q.trim() })}</p>
      ) : (
        <ul class="module-list">
          {list.map((m) => (
            <ModuleRow m={m} key={m.id} onFlow={(f) => setFlow({ module: m.id, ...f })} />
          ))}
        </ul>
      )}
      {others.length > 0 && <Catalogue list={others} />}
      {flow && <SetupFlow module={flow.module} flow={flow.id} title={flow.title} onClose={() => setFlow(null)} />}
    </>
  );
}

export function ModulesPage() {
  return (
    <div class="page">
      <PageHead
        title={t('modules.title')}
        back="/settings/technical"
        actions={
          may('configure') && (
            <LinkButton href="/add" icon="plus" variant="primary" size="sm">
              {t('add.title')}
            </LinkButton>
          )
        }
      />
      <ModulesList />
    </div>
  );
}
