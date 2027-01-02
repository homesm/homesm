// Networks, in two layers. First (Settings › Networks): a card per kind of network
// HomeSM runs (Zigbee, Z-Wave, Thread, Matter, Bluetooth) that some module
// offers, with this home's networks of the kind in a line ("2 networks · 6
// devices"), one state for them and whether some are shared with other
// homes, or "Not set up yet" and the button that sets the first one up.
// How this machine itself connects is in Settings › Connection. Second
// (/settings/networks/<kind>): what the kind is for, this home's networks of it as
// cards, and setting up another. A network's page: what it runs on or is
// heard through, its channel and finding the best one, which homes use it,
// stopping, starting and restarting it, adding a device to it, its devices,
// and what its module offers for it (its settings, its radio, a backup),
// each started for it.
import { signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { Link, useLocation, useSearch } from 'wouter-preact';
import { ApiError, api, here } from '../api/client';
import type { InstallationHome, Module, ModuleFlow, ModuleNetwork, Operation } from '../api/types';
import { confirm } from '../kit/dialog';
import { Icon, type IconName } from '../kit/icons';
import { Button, Card, Empty, LinkButton, PageHead, Pill, SelectField, SwitchRow, TextField, type Tone } from '../kit/kit';
import { floorGroups, deviceIcon, placeName } from '../home/model';
import { createRoom } from '../home/NewDevices';
import { errorText } from '../state/errors';
import { devices, modules, operations, upsertOperation, useTopics } from '../state/live';
import { building, isAdmin, may, runs, session, system } from '../state/system';
import { toast } from '../state/toasts';
import { compare, list as listOf } from '../text/format';
import { t } from '../text/t';
import { OwnProgram } from './OwnProgram';
import { SetupFlow } from './SetupFlow';
import { Pairing } from './add/Pairing';
import {
  type Net,
  type NetKind,
  anotherNetwork,
  channelFlow,
  connected,
  devicesOn,
  firstNetwork,
  howName,
  isNetKind,
  kindsOffered,
  netFacts as facts,
  netName,
  networkHref,
  networksOf,
  pairs,
  plainName,
  ready,
  stateName,
  stateTone,
  turnOn,
} from './add/connect';
import '../styles/pages.css';

const count = (n: Net) => (devices.value ? devicesOn(n, devices.value).length : (n.net.devices ?? 0));

const KIND_ICONS: Record<NetKind, IconName> = { zigbee: 'layers', zwave: 'layers', thread: 'layers', matter: 'link', bluetooth: 'signal' };

/** What each kind of network is for, in a sentence. */
const KIND_TEXT: Record<NetKind, () => string> = {
  zigbee: () => t('net.about.zigbee'),
  zwave: () => t('net.about.zwave'),
  thread: () => t('net.about.thread'),
  matter: () => t('net.about.matter'),
  bluetooth: () => t('net.about.bluetooth'),
};

/** The button that sets the first network of a kind up, in the kind's words. */
const SET_UP: Record<NetKind, () => string> = {
  zigbee: () => t('net.set_up.zigbee'),
  zwave: () => t('net.set_up.zwave'),
  thread: () => t('net.set_up.thread'),
  matter: () => t('net.set_up.matter'),
  bluetooth: () => t('net.set_up.bluetooth'),
};

/** Where "Add a device" goes after a network of this kind is set up: Thread's devices are added as Matter devices. */
const addHref = (kind: string) => (kind === 'thread' ? '/add/matter' : `/add/${kind}`);

/** The home this page shows. */
export const currentHome = () => here?.id ?? system.value?.home ?? session.value?.home ?? '';

// ---------------------------------------------------------------- the homes of this installation

/** The installation's homes the person sees, read again as a page that names them opens, and kept meanwhile. */
const homeList = signal<InstallationHome[] | null>(null);

/** The homes of this installation, where there may be more than one (several the person may open, or a building); none otherwise. */
function useHomes(): InstallationHome[] {
  const several = (session.value?.homes ?? 1) > 1 || building.value;
  useEffect(() => {
    if (!several) return;
    api.installation().then(
      (i) => (homeList.value = i.homes),
      () => undefined,
    );
  }, [several]);
  return several ? (homeList.value ?? []) : [];
}

interface Sharing {
  /** It serves every home. */
  every: boolean;
  /** The other homes it serves that the person sees, with their names and, where given, their devices on it. */
  others: { id: string; name?: string; devices?: number }[];
  /** Other homes it serves that the person does not see. */
  unseen: number;
}

/** Which other homes a network serves, as far as the person may know; undefined when it is this home's alone (or the person knows of no other). */
function sharing(n: ModuleNetwork, homes: InstallationHome[]): Sharing | undefined {
  const me = currentHome();
  const by = n.devices_by_home ?? [];
  const named = (id: string) => by.find((x) => x.home === id)?.name ?? homes.find((h) => h.id === id)?.name;
  const counted = (id: string) => by.find((x) => x.home === id)?.devices;
  if (!n.homes) {
    const others = (by.length ? by.map((x) => x.home) : homes.map((h) => h.id)).filter((id) => id !== me);
    if (!others.length) return undefined;
    return { every: true, others: others.map((id) => ({ id, name: named(id), devices: counted(id) })), unseen: 0 };
  }
  const others = n.homes.filter((id) => id !== me).map((id) => ({ id, name: named(id), devices: counted(id) }));
  const unseen = (n.other_homes ?? 0) + others.filter((o) => !o.name).length;
  const known = others.filter((o) => !!o.name);
  if (!known.length && !unseen) return undefined;
  return { every: false, others: known, unseen };
}

/** "Shared with Garden flat (3 devices) and 1 other home", or "Shared with every home". */
function sharedLine(s: Sharing): string {
  if (s.every) return t('net.shared_every');
  const names = s.others.map((o) => (o.devices === undefined ? o.name! : t('net.home_devices', { name: o.name!, count: o.devices })));
  if (s.unseen) names.push(t('net.other_homes', { count: s.unseen }));
  return t('net.shared_with', { homes: listOf(names) });
}

// ---------------------------------------------------------------- the first layer

/** One state for a kind's networks: one that does not work first, then one that starts, then those stopped. */
function kindState(nets: Net[]): { tone: Tone; text: string } {
  if (nets.some((n) => n.net.state === 'failed')) return { tone: 'danger', text: t('net.attention') };
  if (nets.some((n) => n.net.state === 'starting')) return { tone: 'info', text: t('net.state.starting') };
  const stopped = nets.filter((n) => n.net.state !== 'running').length;
  if (stopped && nets.length === 1) return { tone: 'neutral', text: stateName(nets[0]?.net.state) };
  if (stopped) return { tone: 'neutral', text: t('net.some_stopped', { count: stopped }) };
  return { tone: 'ok', text: t('net.state.running') };
}

/** "Shared with 2 other homes", "Shared with every home": the most a kind's networks are shared. */
function kindShared(nets: Net[], homes: InstallationHome[]): string | undefined {
  const shares = nets.map((n) => sharing(n.net, homes)).filter((s): s is Sharing => !!s);
  if (!shares.length) return undefined;
  if (shares.some((s) => s.every)) return t('net.shared_every');
  const ids = new Set(shares.flatMap((s) => s.others.map((o) => o.id)));
  const unseen = Math.max(...shares.map((s) => s.unseen));
  return t('net.kind_shared', { count: ids.size + unseen });
}

/** A conversation that sets a network up: the kind, the module and its conversation. */
type Opening = { kind: string; m: Module; f: ModuleFlow; title: string };

/**
 * Sets the first network of a kind up, or another one: the module's
 * conversation whose `purpose` is `network`, its modules turned on first
 * when none runs. Answers the conversation to show, or why there is none.
 */
function useSetUp() {
  const [open, setOpen] = useState<Opening | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const start = async (kind: NetKind, title: string) => {
    let first = firstNetwork(kind);
    if (first && 'off' in first) {
      setBusy(kind);
      await turnOn(first.off);
      setBusy(null);
      first = firstNetwork(kind);
    }
    if (first && 'f' in first) setOpen({ kind, m: first.m, f: first.f, title });
    else toast({ tone: 'warn', text: t('net.cannot_set_up', { kind: howName(kind) }) });
  };
  return { open, setOpen, busy, start };
}

function SetUpDialog({ open, onClose }: { open: Opening; onClose: () => void }) {
  const [, go] = useLocation();
  return <SetupFlow module={open.m.id} flow={open.f.id} title={open.title} next={{ label: t('add.title'), run: () => go(addHref(open.kind)) }} onClose={onClose} />;
}

/** A kind with no network yet: "Not set up yet", and for someone who may, the button that sets one up. */
function KindToSetUp({ kind, setUp }: { kind: NetKind; setUp: ReturnType<typeof useSetUp> }) {
  const can = may('configure') && !!firstNetwork(kind);
  return (
    <div class="card net-kind">
      <div class="module-head">
        <span class="row-icon">
          <Icon name={KIND_ICONS[kind]} size={18} />
        </span>
        <span class="row-text">
          <span class="row-title">{howName(kind)}</span>
          <span class="row-sub">{t('net.not_set_up')}</span>
        </span>
      </div>
      {can && (
        <Button variant="primary" icon="plus" block class="net-kind-btn" busy={setUp.busy === kind} onClick={() => void setUp.start(kind, SET_UP[kind]())}>
          {SET_UP[kind]()}
        </Button>
      )}
    </div>
  );
}

/** Settings › Networks: the kinds of network, each opening its page. */
export function NetworksSection() {
  useTopics('modules', 'devices', 'places');
  const list = modules.value;
  const homes = useHomes();
  const setUp = useSetUp();
  if (!list) return <div aria-busy="true" />;
  const configure = may('configure');
  const kinds = kindsOffered(list)
    .map((kind) => ({ kind, nets: networksOf(list, kind) }))
    .filter((k) => k.nets.length > 0 || (configure && !!firstNetwork(k.kind)));
  return (
    <div class="stack">
      <p class="muted">{t('net.intro')}</p>
      {!kinds.length ? (
        <Empty icon="layers" title={t('net.nothing')}>
          {configure ? t('net.nothing_text') : t('net.nothing_ask')}
        </Empty>
      ) : (
        <div class="module-grid">
          {kinds.map(({ kind, nets }) => {
            if (!nets.length) return <KindToSetUp key={kind} kind={kind} setUp={setUp} />;
            const state = kindState(nets);
            const shared = kindShared(nets, homes);
            const devicesThere = nets.reduce((a, n) => a + count(n), 0);
            return (
              <Link key={kind} href={`/settings/networks/${kind}`} class="card net-card">
                <div class="module-head">
                  <span class="row-icon">
                    <Icon name={KIND_ICONS[kind]} size={18} />
                  </span>
                  <span class="row-text">
                    <span class="row-title">{howName(kind)}</span>
                    <span class="row-sub">{[t('net.networks', { count: nets.length }), t('net.devices', { count: devicesThere })].join(' · ')}</span>
                    {shared && <span class="row-sub">{shared}</span>}
                  </span>
                  <Pill tone={state.tone}>{state.text}</Pill>
                </div>
              </Link>
            );
          })}
        </div>
      )}
      {setUp.open && <SetUpDialog open={setUp.open} onClose={() => setUp.setOpen(null)} />}
    </div>
  );
}

// ---------------------------------------------------------------- the second layer

/** A network's card: "Zigbee network · SMHUB radio 1 · Living room · 23 devices · channel 20", its state, and with whom it is shared. */
function NetworkCard({ n, homes }: { n: Net; homes: InstallationHome[] }) {
  const s = sharing(n.net, homes);
  return (
    <Link href={networkHref(n)} class="card net-card">
      <div class="module-head">
        <span class="row-icon">
          <Icon name={n.kind === 'bluetooth' ? 'signal' : 'layers'} size={18} />
        </span>
        <span class="row-text">
          <OwnProgram m={n.module} />
          <span class="row-title">{netName(n)}</span>
          <span class="row-sub">{facts(n, count(n))}</span>
          {s && <span class="row-sub">{sharedLine(s)}</span>}
        </span>
        <Pill tone={stateTone(n.net.state)}>{stateName(n.net.state)}</Pill>
      </div>
    </Link>
  );
}

/** A kind of network (`/settings/networks/<kind>`): what it is for, this home's networks of it, and setting up another. */
export function KindPage({ params }: { params: { kind: string } }) {
  useTopics('modules', 'devices', 'places');
  const list = modules.value;
  const homes = useHomes();
  const setUp = useSetUp();
  const kind = params.kind;
  if (!list) return <div class="page" aria-busy="true" />;
  if (!isNetKind(kind))
    return (
      <div class="page">
        <PageHead title={t('net.title')} back="/settings/networks" />
        <Empty icon="search" title={t('net.gone')} action={<LinkButton href="/settings/networks">{t('net.title')}</LinkButton>} />
      </div>
    );
  const configure = may('configure');
  const nets = networksOf(list, kind).sort((a, b) => compare(netName(a), netName(b)));
  const another = configure && nets.length ? anotherNetwork(kind, list) : undefined;
  return (
    <div class="page">
      <PageHead
        title={howName(kind)}
        sub={KIND_TEXT[kind]()}
        back="/settings/networks"
        actions={
          configure &&
          nets.length > 0 && (
            <LinkButton href={addHref(kind)} icon="plus" variant="primary" size="sm">
              {t('add.title')}
            </LinkButton>
          )
        }
      />
      <div class="module-grid">
        {!nets.length && <KindToSetUp kind={kind} setUp={setUp} />}
        {nets.map((n) => (
          <NetworkCard key={`${n.module.id}/${n.net.id}`} n={n} homes={homes} />
        ))}
        {another && (
          <button type="button" class="card net-card" onClick={() => setUp.setOpen({ kind, m: another.m, f: another.f, title: t('net.another', { kind: howName(kind) }) })}>
            <div class="module-head">
              <span class="row-icon">
                <Icon name="plus" size={18} />
              </span>
              <span class="row-text">
                <span class="row-title">{t('net.another', { kind: howName(kind) })}</span>
                <span class="row-sub">{t('net.another_text')}</span>
              </span>
              <Icon name="right" size={16} class="row-chevron" />
            </div>
          </button>
        )}
      </div>
      {setUp.open && <SetUpDialog open={setUp.open} onClose={() => setUp.setOpen(null)} />}
    </div>
  );
}

// ---------------------------------------------------------------- a network's page

/** Whether this home uses the network alone. */
const alone = (n: Net) => n.net.homes?.length === 1 && n.net.homes[0] === currentHome() && !n.net.other_homes;

/** Whether the person stops, starts and restarts the network: `configure` for the home that uses it alone; else whoever turns modules on and off. */
const mayRun = (n: Net) => runs('configure') || (alone(n) && may('configure'));

type Choice = 'only' | 'every' | 'chosen';

/**
 * "Which homes use this network?": only this home, every home (also those
 * added later), or the homes chosen, each a switch; this home stays among
 * them. Saved as it is chosen, with an "Undo".
 */
function NetworkHomes({ n, homes }: { n: Net; homes: InstallationHome[] }) {
  const me = currentHome();
  const served = n.net.homes;
  const now: Choice = !served ? 'every' : served.length === 1 && served[0] === me && !n.net.other_homes ? 'only' : 'chosen';
  const [picked, setPicked] = useState<Choice | null>(null);
  const [busy, setBusy] = useState(false);
  const choice = picked ?? now;
  const save = async (list: string[] | null) => {
    setBusy(true);
    try {
      const saved = await api.networkHomes(n.module.id, n.net.id, list);
      modules.value = (modules.peek() ?? []).map((x) => (x.id === saved.id ? saved : x));
      setPicked(null);
    } catch (e) {
      const text = e instanceof ApiError && e.status === 409 ? t('net.homes_in_use') : errorText(e);
      toast({ tone: 'warn', text: t('net.homes_failed'), detail: text });
    } finally {
      setBusy(false);
    }
  };
  const on = new Set(served ?? homes.map((h) => h.id));
  on.add(me);
  const options: { value: Choice; title: string; text: string }[] = [
    { value: 'only', title: t('net.homes_only'), text: t('net.homes_only_text') },
    { value: 'every', title: t('net.homes_every'), text: t('net.homes_every_text') },
    { value: 'chosen', title: t('net.homes_chosen'), text: t('net.homes_chosen_text') },
  ];
  const pick = (c: Choice) => {
    if (busy || c === choice) return;
    if (c === 'only') void save([me]);
    else if (c === 'every') void save(null);
    else setPicked('chosen');
  };
  return (
    <Card title={t('net.homes_title')}>
      <div class="choice-list" role="radiogroup" aria-label={t('net.homes_title')}>
        {options.map((o) => (
          <button type="button" role="radio" aria-checked={o.value === choice} class="choice choice-pick" key={o.value} disabled={busy} onClick={() => pick(o.value)}>
            <span class="choice-title">
              {o.value === choice && <Icon name="check" size={16} />} {o.title}
            </span>
            <span class="choice-text">{o.text}</span>
          </button>
        ))}
      </div>
      {choice === 'chosen' && (
        <div class="list">
          {homes.map((h) => (
            <SwitchRow
              key={h.id}
              label={h.id === me ? t('net.homes_this', { name: h.name }) : h.name}
              checked={on.has(h.id)}
              disabled={busy || h.id === me}
              onChange={(v) => {
                const next = new Set(on);
                if (v) next.add(h.id);
                else next.delete(h.id);
                void save(homes.map((x) => x.id).filter((id) => next.has(id)));
              }}
            />
          ))}
        </div>
      )}
    </Card>
  );
}

type Radio = NonNullable<ModuleNetwork['radios']>[number];
const NEW = '+new';

/** "Where is this radio?": the room picker devices use, with a new room, saved as it is chosen. */
function RadioPlace({ n, radio }: { n: Net; radio: Radio }) {
  const [room, setRoom] = useState(radio.place ?? '');
  const [newRoom, setNewRoom] = useState('');
  const [busy, setBusy] = useState(false);
  const options = [
    ...floorGroups.value.flatMap((g) =>
      [...g.rooms].sort((a, b) => compare(a.name, b.name)).map((r) => ({ value: r.id, label: g.floor ? `${r.name} (${g.floor.name})` : r.name })),
    ),
    { value: NEW, label: t('arrive.new_room') },
  ];
  const save = async (place: string) => {
    setBusy(true);
    try {
      const saved = await api.placeRadio(n.module.id, n.net.id, radio.id, place);
      modules.value = (modules.peek() ?? []).map((x) => (x.id === saved.id ? saved : x));
      setRoom(place);
      setNewRoom('');
    } catch (e) {
      toast({ tone: 'warn', text: t('net.radio_place_failed', { name: radio.title }), detail: errorText(e) });
      setRoom(radio.place ?? '');
    } finally {
      setBusy(false);
    }
  };
  const choose = (v: string) => {
    setRoom(v);
    if (v !== NEW) void save(v);
  };
  return (
    <div class="radio-place">
      <SelectField label={t('net.radio_where')} value={room} onValue={choose} options={options} placeholder={t('arrive.no_room')} disabled={busy} />
      {room === NEW && (
        <form
          class="cluster"
          onSubmit={async (e) => {
            e.preventDefault();
            if (!newRoom.trim()) return;
            setBusy(true);
            try {
              const p = await createRoom(newRoom.trim());
              await save(p.id);
            } catch (err) {
              toast({ tone: 'warn', text: t('net.radio_place_failed', { name: radio.title }), detail: errorText(err) });
              setBusy(false);
            }
          }}
        >
          <TextField label={t('arrive.room_name')} value={newRoom} onValue={setNewRoom} maxLength={60} placeholder={t('new.new_room_hint')} />
          <Button type="submit" size="sm" variant="primary" icon="check" busy={busy} disabled={!newRoom.trim()}>
            {t('common.save')}
          </Button>
        </form>
      )}
    </div>
  );
}

type Verb = 'stop' | 'start' | 'restart';
const LABEL = { stop: 'net.stop', start: 'net.start', restart: 'net.restart' } as const;
const BUSY = { stop: 'net.stopping', start: 'net.starting', restart: 'net.restarting' } as const;
const FAILED = { stop: 'net.stop_failed', start: 'net.start_failed', restart: 'net.restart_failed' } as const;
const ICONS = { stop: 'stop', start: 'play', restart: 'refresh' } as const;
const final = (o: Operation | undefined) => !!o && o.state !== 'running' && o.state !== 'queued';

/** What stopping does, in plain words, for the question asked first: "Stop the Zigbee network on SMHUB radio 1?" and "Its 6 devices stop working until you start it again. Its radio is then free for another program." */
function stopWords(n: Net, count: number): { title: string; text: string } {
  const radios = n.net.radios ?? [];
  const name = plainName(n);
  const only = radios.length === 1 ? radios[0] : undefined;
  return {
    title: only ? t('net.stop_question', { name, radio: only.title }) : t('net.stop_question_plain', { name }),
    text: [count > 0 && t('net.stop_devices', { count }), radios.length > 0 && t('net.stop_radio', { count: radios.length })].filter(Boolean).join(' '),
  };
}

/**
 * "Restart" and "Stop" for a network that runs or does not work, "Start" for
 * one that is stopped: Stop asks first. The pressed one says what it does
 * until the module reports the end, the others wait; a failure says why in
 * the module's words.
 */
function NetworkControls({ n, count }: { n: Net; count: number }) {
  const [pressed, setPressed] = useState<Verb | null>(null);
  const [run, setRun] = useState<{ verb: Verb; op: string; stopped: boolean } | null>(null);
  const [refused, setRefused] = useState<{ verb: Verb; text: string } | null>(null);
  const live = run ? operations.value.get(run.op) : undefined;
  const running = !!live && !final(live);
  const busy = pressed ?? (running && run ? run.verb : null);
  // While it runs, the buttons stay those it was pressed among.
  const stopped = running && run ? run.stopped : n.net.state === 'stopped';
  const verbs: Verb[] = stopped ? ['start'] : ['restart', 'stop'];
  const failed = refused ?? (run && live?.state === 'failed' ? { verb: run.verb, text: live.error ?? '' } : null);
  const go = async (verb: Verb) => {
    if (verb === 'stop') {
      const words = stopWords(n, count);
      if (!(await confirm({ title: words.title, text: words.text || undefined, yes: t('net.stop'), danger: true }))) return;
    }
    const was = n.net.state === 'stopped';
    setRefused(null);
    setRun(null);
    setPressed(verb);
    try {
      const o = await api.networkControl(n.module.id, n.net.id, verb);
      // The end may have arrived on the event connection already.
      if (!final(operations.peek().get(o.id))) upsertOperation(o);
      setRun({ verb, op: o.id, stopped: was });
    } catch (e) {
      setRefused({ verb, text: errorText(e) });
    } finally {
      setPressed(null);
    }
  };
  return (
    <div class="stack-sm">
      <div class="cluster">
        {verbs.map((v) => (
          <Button key={v} icon={ICONS[v]} busy={busy === v} disabled={!!busy} onClick={() => void go(v)}>
            {busy === v ? t(BUSY[v]) : t(LABEL[v])}
          </Button>
        ))}
      </div>
      {failed && (
        <div class="notice tone-warn" role="alert">
          <Icon name="warn" />
          <div class="notice-body">
            <span>{t(FAILED[failed.verb])}</span>
            {failed.text && <span class="small">{failed.text}</span>}
          </div>
        </div>
      )}
    </div>
  );
}

/** What the module's conversations for this network are for, in order: adding, the network itself, the rest. */
const ORDER: Record<string, number> = { add: 0, network: 1 };

export function NetworkPage({ params }: { params: { module: string; id: string } }) {
  useTopics('modules', 'devices', 'places', 'operations');
  const homes = useHomes();
  const [flow, setFlow] = useState<ModuleFlow | null>(null);
  // "Pair it again" on a device's page comes here with ?pair=1: the window opens at once.
  const search = useSearch();
  const [adding, setAdding] = useState(() => new URLSearchParams(search).has('pair'));
  const [backing, setBacking] = useState(false);
  const list = modules.value;
  const id = decodeURIComponent(params.id);
  const module = decodeURIComponent(params.module);
  const n = networksOf(list ?? []).find((x) => x.module.id === module && x.net.id === id);
  if (!list) return <div class="page" aria-busy="true" />;
  if (!n)
    return (
      <div class="page">
        <PageHead title={t('net.title')} back="/settings/networks" />
        <Empty icon="search" title={t('net.gone')} action={<LinkButton href="/settings/networks">{t('net.title')}</LinkButton>} />
      </div>
    );
  const configure = may('configure');
  const on = devicesOn(n, devices.value ?? []).sort((a, b) => compare(a.name, b.name));
  const all = n.module.setup_flows ?? [];
  const flows = (n.net.setup ?? [])
    .map((f) => all.find((x) => x.id === f))
    .filter((f): f is ModuleFlow => !!f)
    .sort((a, b) => (ORDER[a.purpose ?? ''] ?? 2) - (ORDER[b.purpose ?? ''] ?? 2));
  const pairing = pairs(n);
  const addFlows = pairing ? [] : flows.filter((f) => f.purpose === 'add');
  const channel = channelFlow(n);
  const otherFlows = flows.filter((f) => !addFlows.includes(f) && f !== channel);
  const working = ready(n.module);
  const shared = sharing(n.net, homes);
  const backup = async () => {
    setBacking(true);
    try {
      upsertOperation(await api.makeBackup());
      toast({ tone: 'info', text: t('net.backup_started') });
    } catch (e) {
      toast({ tone: 'warn', text: t('net.backup_failed'), detail: errorText(e) });
    } finally {
      setBacking(false);
    }
  };
  return (
    <div class="page">
      <OwnProgram m={n.module} />
      <PageHead title={netName(n)} sub={facts(n, on.length)} back={`/settings/networks/${n.kind}`} />
      <div class="device-grid">
        <div class="stack">
          <Card title={t('net.state')} actions={<Pill tone={stateTone(n.net.state)}>{stateName(n.net.state)}</Pill>}>
            {n.net.detail && <p class="small">{n.net.detail}</p>}
            {(n.net.radios ?? []).length > 0 && (
              <>
                <h3 class="control-title">{n.kind === 'bluetooth' ? t('net.listeners') : t('net.radio')}</h3>
                <div class="list">
                  {(n.net.radios ?? []).map((r) => (
                    <div class="stack-sm" key={r.id}>
                      <div class="row">
                        <span class="row-icon">
                          <Icon name="signal" size={18} />
                        </span>
                        <span class="row-text">
                          <span class="row-title">{r.title}</span>
                          {(r.place || r.detail) && <span class="row-sub">{[placeName(r.place), r.detail].filter(Boolean).join(' · ')}</span>}
                        </span>
                        {r.state && <Pill tone={stateTone(r.state)}>{stateName(r.state)}</Pill>}
                      </div>
                      {configure && (!building.value || mayRun(n)) && <RadioPlace n={n} radio={r} key={`${r.id}/${r.place ?? ''}`} />}
                    </div>
                  ))}
                </div>
              </>
            )}
            {(n.net.channel !== undefined || channel) && (
              <div class="cluster net-channel">
                {n.net.channel !== undefined && <p class="muted small">{t('net.channel_long', { channel: n.net.channel })}</p>}
                {channel && configure && working && n.net.state === 'running' && (
                  <Button size="sm" icon="wand" onClick={() => setFlow(channel)}>
                    {t('net.best_channel')}
                  </Button>
                )}
              </div>
            )}
            {shared && <p class="muted small">{sharedLine(shared)}</p>}
            {n.net.control && connected(n.module) && mayRun(n) && <NetworkControls n={n} count={n.net.devices ?? on.length} />}
          </Card>
          {configure && working && n.net.state !== 'stopped' && (pairing || addFlows.length > 0) && (
            <Card title={t('add.title')}>
              {pairing ? (
                adding ? (
                  <Pairing n={n} autoStart />
                ) : (
                  <div>
                    <Button variant="primary" icon="plus" onClick={() => setAdding(true)}>
                      {t('net.add_device')}
                    </Button>
                  </div>
                )
              ) : (
                <div class="cluster">
                  {addFlows.map((f) => (
                    <Button key={f.id} variant="primary" icon="plus" class="net-kind-btn" onClick={() => setFlow(f)}>
                      {f.title}
                    </Button>
                  ))}
                </div>
              )}
            </Card>
          )}
          {configure && working && (otherFlows.length > 0 || n.net.backup) && (
            <Card title={t('net.manage')}>
              <div class="cluster">
                {otherFlows.map((f) => (
                  <Button key={f.id} icon={f.purpose === 'network' ? 'sliders' : f.purpose === 'add' ? 'plus' : 'wand'} class="net-kind-btn" onClick={() => setFlow(f)}>
                    {f.title}
                  </Button>
                ))}
                {n.net.backup && isAdmin.value && (
                  <Button icon="copy" busy={backing} onClick={backup}>
                    {t('net.backup')}
                  </Button>
                )}
              </div>
              {n.net.backup && <p class="muted small">{t('net.backup_text')}</p>}
            </Card>
          )}
          {runs('configure') && homes.length > 1 && <NetworkHomes n={n} homes={homes} key={JSON.stringify(n.net.homes ?? null)} />}
        </div>
        <div class="stack">
          <Card title={t('net.its_devices', { count: on.length })}>
            {!on.length ? (
              <p class="muted">{t('net.no_devices')}</p>
            ) : (
              <div class="list">
                {on.map((d) => (
                  <Link key={d.id} href={`/device/${d.id}`} class="row row-link">
                    <span class="row-icon">
                      <Icon name={deviceIcon(d)} size={18} />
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
      {flow && <SetupFlow module={n.module.id} flow={flow.id} network={n.net.id} title={flow.title} arrivals={flow.purpose === 'add'} onClose={() => setFlow(null)} />}
    </div>
  );
}

