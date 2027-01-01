// "Add a device": first "How does it connect?", as plain cards with examples,
// then the way that fits: Zigbee (the network set up once, then a pairing
// window), Bluetooth (what listens, then what is heard nearby), Wi-Fi or
// cable (a search of the home network, by brand; a device found whose
// firmware is too old is listed with why, and not added), an infrared remote, an
// account or a service, or something of the home's own. Choosing a way
// turns on what it needs, for an administrator; the word "module" is never
// used. A program of the administrator's own (Module.developer) and an app
// from the Marketplace (Module.app) are the exception twice: this page never
// turns one on (its own switch on the Modules page does), and wherever it or
// its words stand, its label stands before them (OwnProgram).
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import type { Module, ModuleFlow, SetupStep } from '../../api/types';
import { Icon, type IconName } from '../../kit/icons';
import { lazyPage, lazyPart } from '../../kit/lazy';
import { Button, Card, Empty, LinkButton, PageHead, Pill, Spinner, TextField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { devices, modules, useTopics } from '../../state/live';
import { demo, isAdmin, may } from '../../state/system';
import { toast } from '../../state/toasts';
import { compare } from '../../text/format';
import { t } from '../../text/t';
import { notOurs, offText, OwnProgram, waitingText } from '../OwnProgram';
import { SetupFlow } from '../SetupFlow';
import { ItemLabel } from '../settings/MarketLabel';
import { TooOld } from '../StepParts';
import { Pairing } from './Pairing';
import { WhichHome } from './WhichHome';
import { type How, type Net, current, devicesOn, flowsFor, howName, isHow, mayTurnOn, modulesFor, netFacts, netName, networksOf, ownOff, ready, stateName, stateTone, toTurnOn, turnOn } from './connect';
import { type Found, type Search, foundIn, searchLan } from './search';
import '../../styles/pages.css';

const HelperDialog = lazyPage(() => import('../helpers').then((x) => x.HelperDialog));
const ListDialog = lazyPage(() => import('../../lists/dialogs').then((x) => x.ListDialog));
const CalendarDialog = lazyPage(() => import('../Calendar').then((x) => x.CalendarDialog));

/** What a home of one's own connects, in a demo (Modules.tsx). */
const Catalogue = lazyPart(() => import('../Modules').then((x) => x.Catalogue));

/** Set-up conversations that have a page of their own, by module and flow. */
const FLOW_PAGES: Record<string, string> = { 'described/describe': '/add/descriptions' };

interface Way {
  how: How;
  icon: IconName;
  title: () => string;
  examples: () => string;
}

const WAYS: Way[] = [
  { how: 'zigbee', icon: 'layers', title: () => t('add.zigbee'), examples: () => t('add.zigbee_examples') },
  { how: 'zwave', icon: 'layers', title: () => t('add.zwave'), examples: () => t('add.zwave_examples') },
  { how: 'matter', icon: 'link', title: () => t('add.matter'), examples: () => t('add.matter_examples') },
  { how: 'bluetooth', icon: 'signal', title: () => t('add.bluetooth'), examples: () => t('add.bluetooth_examples') },
  { how: 'lan', icon: 'wifi', title: () => t('add.lan'), examples: () => t('add.lan_examples') },
  { how: 'infrared', icon: 'button', title: () => t('add.infrared'), examples: () => t('add.infrared_examples') },
  { how: 'service', icon: 'cloud', title: () => t('add.service'), examples: () => t('add.service_examples') },
  { how: 'home', icon: 'sliders', title: () => t('add.home'), examples: () => t('add.home_examples') },
];

/** "How does it connect?" */
export function AddPage() {
  useTopics('modules');
  const list = modules.value;
  const offered = (how: How) => how === 'home' || modulesFor(how, list ?? []).length > 0;
  return (
    <div class="page">
      <PageHead title={t('add.title')} sub={t('add.how')} back="/devices" />
      <WhichHome />
      {!list ? (
        <div aria-busy="true" />
      ) : (
        <div class="flow-list ways">
          {WAYS.filter((w) => offered(w.how)).map((w) => (
            <Link key={w.how} href={`/add/${w.how}`} class="flow-card way-card">
              <span class="row-icon">
                <Icon name={w.icon} />
              </span>
              <span class="row-text">
                <span class="row-title">{w.title()}</span>
                <span class="row-sub">{w.examples()}</span>
              </span>
              <Icon name="right" size={16} class="row-chevron" />
            </Link>
          ))}
        </div>
      )}
      {isAdmin.value && (
        <p class="muted small">
          {t('add.technical')} <Link href="/settings/technical">{t('settings.technical')}</Link>
        </p>
      )}
    </div>
  );
}

/** The modules of a way of connecting: those that run, and what is in the way when none does. For an administrator, the ones of HomeSM's own that are off are turned on when none runs; a program of the administrator's own that is off is named as that and left off. One whose program is away (`waiting`) is said to be waited for, with no alert, whether or not other modules of the way run. */
function useWay(how: How, auto = true) {
  const list = modulesFor(how);
  const on = list.filter(ready);
  const off = list.filter(mayTurnOn);
  const failing = list.filter((m) => m.enabled && !ready(m) && m.state !== 'starting' && m.state !== 'waiting');
  const away = list.filter((m) => m.enabled && m.state === 'waiting');
  const starting = list.filter((m) => m.enabled && m.state === 'starting');
  const admin = isAdmin.value;
  const [turning, setTurning] = useState(false);
  const loaded = !!modules.value;
  useEffect(() => {
    if (!auto || !admin || !loaded || turning) return;
    const turn = toTurnOn(how);
    if (!turn.length) return;
    setTurning(true);
    void turnOn(turn).finally(() => setTurning(false));
  }, [loaded, auto]);
  return {
    list,
    on,
    waiting: !on.length && (turning || starting.length > 0),
    blocked: !on.length && !turning && !starting.length && off.length > 0 && !admin,
    failing: on.length ? [] : failing,
    away,
    ownOff: on.length || turning || starting.length ? [] : list.filter(ownOff),
  };
}

/** A program of the administrator's own or an app that is off: said in HomeSM's words under its label, with the way to its switch for an administrator. */
function OwnOff({ m }: { m: Module }) {
  return (
    <div class="notice tone-info">
      <Icon name="info" />
      <div class="notice-body">
        <OwnProgram m={m} />
        <span>{offText(m)}</span>
        {may('administer') && (
          <div>
            <LinkButton size="sm" href="/modules">
              {t('modules.title')}
            </LinkButton>
          </div>
        )}
      </div>
    </div>
  );
}

/** A program of the administrator's own that is away: waited for, said under its label in HomeSM's words with what the core says of it, and no alert. */
function Away({ m }: { m: Module }) {
  return (
    <div class="notice tone-info">
      <Icon name="info" />
      <div class="notice-body">
        <OwnProgram m={m} />
        <span>{t('modules.state.waiting')}</span>
        {waitingText(m) && <span class="small away-detail">{waitingText(m)}</span>}
      </div>
    </div>
  );
}

/** The notice of each program of the administrator's own of a way that is waited for: beside the modules of the way that run, too. */
function AwayNotices({ how }: { how: How }) {
  return (
    <>
      {modulesFor(how)
        .filter(waitedFor)
        .map((m) => (
          <Away key={m.id} m={m} />
        ))}
    </>
  );
}

/** A program of the administrator's own that is turned on and waited for. */
const waitedFor = (m: Module) => !!m.developer && m.enabled && m.state === 'waiting';

/** What stands in the way of a way of connecting, if anything, and each program of one's own of it that is waited for. */
function Hold({ how, w }: { how: How; w: ReturnType<typeof useWay> }) {
  return (
    <>
      <Blocked how={how} w={w} />
      {w.away.map((m) => (
        <Away key={m.id} m={m} />
      ))}
    </>
  );
}

function Blocked({ how, w }: { how: How; w: ReturnType<typeof useWay> }) {
  if (w.waiting)
    return (
      <p class="cluster muted" role="status">
        <Spinner /> {t('add.getting_ready', { how: howName(how) })}
      </p>
    );
  if (w.blocked)
    return (
      <div class="notice tone-info">
        <Icon name="info" />
        <div class="notice-body">{t('add.off', { how: howName(how) })}</div>
      </div>
    );
  if (w.failing.length)
    return (
      <div class="notice tone-warn" role="alert">
        <Icon name="warn" />
        <div class="notice-body">
          <span>{t('add.not_working', { how: howName(how) })}</span>
          {w.failing.map(
            (m) =>
              m.detail && (
                <span class="small" key={m.id}>
                  <OwnProgram m={m} />
                  {waitingText(m)}
                </span>
              ),
          )}
        </div>
      </div>
    );
  if (w.ownOff[0]) return <OwnOff m={w.ownOff[0]} />;
  return null;
}

/** A conversation to start: a module's, for one of its networks when `net` is given. */
type Open = { m: Module; f: ModuleFlow; net?: Net; resume?: SetupStep; pick?: string; past?: boolean; next?: { label: string; run: () => void } };

function FlowDialog({ open, onClose }: { open: Open; onClose: () => void }) {
  return <SetupFlow module={open.m.id} flow={open.f.id} network={open.net?.net.id} title={open.f.title} resume={open.resume} pick={open.pick} past={open.past} arrivals next={open.next} onClose={onClose} />;
}

/**
 * The conversations of these modules that add devices this way, each for
 * the network it belongs to: when a module has several networks of the
 * kind, one per network that lists it in `setup`, named by the network.
 */
function perNetwork(mods: Module[], how: How): Open[] {
  return mods.flatMap((m) => {
    const nets = networksOf([m], how);
    return flowsFor(m, how, 'add').flatMap((f) => {
      const on = nets.filter((n) => (n.net.setup ?? []).includes(f.id));
      return nets.length > 1 && on.length ? on.map((net) => ({ m, f, net })) : [{ m, f }];
    });
  });
}

/** A card per set-up conversation. */
function FlowCards({ flows, icon, onOpen, sub }: { flows: Open[]; icon: IconName; onOpen: (o: Open) => void; sub?: (m: Module) => string | undefined }) {
  return (
    <div class="flow-list">
      {flows.map((o) => {
        const { m, f, net } = o;
        const page = net ? undefined : FLOW_PAGES[`${m.id}/${f.id}`];
        const line = net ? netName(net) : sub?.(m);
        const key = `${m.id}/${f.id}/${net?.net.id ?? ''}`;
        const body = (
          <>
            <span class="row-icon">
              <Icon name={icon} />
            </span>
            <span class="row-text">
              <OwnProgram m={m} />
              <span class="row-title">{f.title}</span>
              {line && <span class="row-sub">{line}</span>}
            </span>
            <Icon name="right" size={16} class="row-chevron" />
          </>
        );
        return page ? (
          <Link key={key} href={page} class="flow-card">
            {body}
          </Link>
        ) : (
          <button type="button" class="flow-card" key={key} onClick={() => onOpen(o)}>
            {body}
          </button>
        );
      })}
    </div>
  );
}

/** "Which Zigbee network?": a card per network of the kind, with its radio and how many devices are on it. */
function WhichNetwork({ kind, nets, onPick }: { kind: string; nets: Net[]; onPick: (n: Net) => void }) {
  const all = devices.value ?? [];
  return (
    <Card title={t('add.which_network', { kind: howName(kind) })}>
      <div class="list">
        {nets.map((x) => (
          <button type="button" class="row row-link" key={`${x.module.id}/${x.net.id}`} onClick={() => onPick(x)}>
            <span class="row-icon">
              <Icon name={kind === 'bluetooth' ? 'signal' : 'layers'} size={18} />
            </span>
            <span class="row-text">
              <OwnProgram m={x.module} />
              <span class="row-title">{netName(x)}</span>
              <span class="row-sub">{netFacts(x, devicesOn(x, all).length)}</span>
            </span>
            {x.net.state !== 'running' && <Pill tone={stateTone(x.net.state)}>{stateName(x.net.state)}</Pill>}
            <Icon name="right" size={16} class="row-chevron" />
          </button>
        ))}
      </div>
    </Card>
  );
}

// ---------------------------------------------------------------- Zigbee and Z-Wave

/** A radio network's texts: set it up, then pair on it. */
const RADIO_TEXTS = {
  zigbee: {
    setupTitle: () => t('zigbee.setup_title'),
    setupText: () => t('zigbee.setup_text'),
    setupStart: () => t('zigbee.setup_start'),
    thenPair: () => t('zigbee.then_pair'),
    cannotSetup: () => t('zigbee.cannot_setup'),
    pairTitle: () => t('zigbee.pair_title'),
  },
  zwave: {
    setupTitle: () => t('zwave.setup_title'),
    setupText: () => t('zwave.setup_text'),
    setupStart: () => t('zwave.setup_start'),
    thenPair: () => t('zwave.then_pair'),
    cannotSetup: () => t('zwave.cannot_setup'),
    pairTitle: () => t('zwave.pair_title'),
  },
};

/** A radio network devices join through a pairing window: set it up once, choose it when there are several, pair on it. */
function RadioAdd({ kind }: { kind: 'zigbee' | 'zwave' }) {
  const text = RADIO_TEXTS[kind];
  const w = useWay(kind);
  const [open, setOpen] = useState<Open | null>(null);
  const [chosen, setChosen] = useState<string | null>(null);
  const nets = networksOf(w.on, kind);
  const key = (n: Net) => `${n.module.id}/${n.net.id}`;
  const n = nets.length === 1 ? nets[0] : nets.find((x) => key(x) === chosen);
  const creators = w.on.flatMap((m) => flowsFor(m, kind, 'network').map((f) => ({ m, f })));
  // HomeSM's sentence and its button stand for its own module's conversation. A program of the
  // administrator's own and an app get neither: their label, and the title they gave their conversation.
  const ours = creators.filter((c) => !notOurs(c.m));
  const own = creators.filter((c) => notOurs(c.m));
  const begin = (c: Open) => setOpen({ ...c, next: { label: text.thenPair(), run: () => undefined } });
  return (
    <>
      <Hold how={kind} w={w} />
      {!w.waiting && w.on.length > 0 && !nets.length && (
        <Card title={text.setupTitle()}>
          {ours.length > 0 && <p>{text.setupText()}</p>}
          {ours.length > 0 && (
            <div class="cluster">
              {ours.map((c) => (
                <Button key={`${c.m.id}/${c.f.id}`} variant="primary" icon="wand" onClick={() => begin(c)}>
                  {ours.length > 1 ? c.f.title : text.setupStart()}
                </Button>
              ))}
            </div>
          )}
          {own.length > 0 && <FlowCards flows={own} icon="wand" onOpen={begin} />}
          {!creators.length && <p class="muted small">{text.cannotSetup()}</p>}
        </Card>
      )}
      {nets.length > 1 && !n && <WhichNetwork kind={kind} nets={nets} onPick={(x) => setChosen(key(x))} />}
      {n && (
        <Card
          title={text.pairTitle()}
          actions={
            nets.length > 1 && (
              <Button size="sm" variant="quiet" icon="back" onClick={() => setChosen(null)}>
                {t('add.other_network')}
              </Button>
            )
          }
        >
          <OwnProgram m={n.module} />
          <p class="muted small">{[netName(n), netFacts(n, devicesOn(n, devices.value ?? []).length)].join(' · ')}</p>
          <Pairing n={n} autoStart key={key(n)} />
        </Card>
      )}
      {open && <FlowDialog open={open} onClose={() => setOpen(null)} />}
    </>
  );
}

const ZigbeeAdd = () => <RadioAdd kind="zigbee" />;
const ZwaveAdd = () => <RadioAdd kind="zwave" />;

// ---------------------------------------------------------------- Bluetooth

function BluetoothAdd() {
  const w = useWay('bluetooth');
  const [open, setOpen] = useState<Open | null>(null);
  const [change, setChange] = useState(false);
  const nets = networksOf(w.on, 'bluetooth');
  const radios = nets.flatMap((n) => (n.net.radios ?? []).map((r) => ({ n, r })));
  const listening = radios.filter((x) => x.r.state === 'running');
  const listen = w.on.flatMap((m) => flowsFor(m, 'bluetooth', 'network').map((f) => ({ m, f })));
  const add = perNetwork(w.on, 'bluetooth');
  return (
    <>
      <Hold how="bluetooth" w={w} />
      {!w.waiting && w.on.length > 0 && (
        <Card title={listening.length && !change ? t('bt.listening_title') : t('bt.listen_title')}>
          {listening.length && !change ? (
            <>
              <OwnProgram m={listening.find((x) => notOurs(x.n.module))?.n.module} />
              <p>{t('bt.listening', { names: listening.map((x) => x.r.title).join(', ') })}</p>
              <div>
                <Button size="sm" variant="quiet" icon="pencil" onClick={() => setChange(true)}>
                  {t('bt.change')}
                </Button>
              </div>
            </>
          ) : (
            <>
              <p>{t('bt.listen_text')}</p>
              {radios.length > 0 && (
                <div class="list">
                  {radios.map(({ n, r }) => (
                    <div class="row" key={`${n.module.id}/${n.net.id}/${r.id}`}>
                      <span class="row-icon">
                        <Icon name="signal" size={18} />
                      </span>
                      <span class="row-text">
                        <OwnProgram m={n.module} />
                        <span class="row-title">{r.title}</span>
                        {r.detail && <span class="row-sub">{r.detail}</span>}
                      </span>
                      <Pill tone={stateTone(r.state)}>{stateName(r.state)}</Pill>
                    </div>
                  ))}
                </div>
              )}
              <FlowCards
                flows={listen}
                icon="signal"
                onOpen={(o) => {
                  setChange(false);
                  const look = add[0];
                  setOpen(look ? { ...o, next: { label: t('bt.look'), run: () => setOpen(look) } } : o);
                }}
              />
            </>
          )}
        </Card>
      )}
      {listening.length > 0 && (
        <Card title={t('bt.heard_title')}>
          <p class="muted small">{t('bt.heard_text')}</p>
          <FlowCards flows={add} icon="search" onOpen={setOpen} />
        </Card>
      )}
      {open && <FlowDialog open={open} onClose={() => setOpen(null)} />}
    </>
  );
}

// ---------------------------------------------------------------- Wi-Fi or cable

/** A module's name for people: its first brand, or its name. */
const brandOf = (m: Module) => m.brands?.[0] ?? m.name;

/**
 * What a search found, under the name people look for. An entry stands under its own heading when it carries one
 * (the maker of the description that matched it). Headings are kept apart by module, so that a description's maker
 * never puts its entries under another module's heading of the same name, and what a program of the administrator's
 * own or an app found stands apart under its label, never among a maker's devices that HomeSM found.
 */
interface FoundGroup {
  heading: string;
  own?: Module;
  list: { r: Search; c: Found }[];
}

function foundGroups(results: Search[]): [string, FoundGroup][] {
  const groups = new Map<string, FoundGroup>();
  for (const r of results)
    for (const c of foundIn(r.step)) {
      const heading = c.group ?? brandOf(r.m);
      const key = `${r.m.id}\u0000${heading}`;
      const g = groups.get(key) ?? { heading, own: notOurs(r.m) ? r.m : undefined, list: [] };
      g.list.push({ r, c });
      groups.set(key, g);
    }
  return [...groups.entries()].sort((a, b) => compare(a[1].heading, b[1].heading) || compare(a[0], b[0]));
}

/** The home's own description and the marketplace's installed one a module names by a description's id. */
const labelled = (m: Module, id: string) => {
  const own = m.own_brands?.find((x) => x.description === id);
  return { own, market: own ? undefined : m.market_brands?.find((x) => x.description === id) };
};

/**
 * Whose a description is, in HomeSM's words: "Yours" for one of the home's own, the label of the item a
 * description of the marketplace came with, nothing for a built-in one. On a brand and on a found entry alike.
 */
function DescriptionLabel({ own, market }: { own?: NonNullable<Module['own_brands']>[number]; market?: NonNullable<Module['market_brands']>[number] }) {
  if (own) return <span class="market-label">{t('describe.own_one')}</span>;
  if (market) return <ItemLabel item={{ label: market.label, author: market.author ? { name: market.author } : undefined, from: market.from }} host="" />;
  return null;
}

function LanAdd() {
  const [results, setResults] = useState<Search[] | null>(null);
  const [open, setOpen] = useState<Open | null>(null);
  const [filter, setFilter] = useState('');
  const [busy, setBusy] = useState<string | null>(null);
  const search = async () => {
    setResults(null);
    setResults(await searchLan(isAdmin.peek()));
  };
  useEffect(() => void search(), []);
  const added = (m: Module, id: string) => (devices.value ?? []).some((d) => d.module === m.id && d.module_device === id);
  const sorted = foundGroups(results ?? []);
  // A brand of one of the home's own descriptions says "Yours", one of a description installed from the
  // marketplace the label of its item; either opens the form of that description.
  const all = modulesFor('lan').flatMap((m) =>
    (m.brands?.length ? m.brands : [m.name]).map((b) => {
      const own = m.own_brands?.find((x) => x.brand === b);
      return { b, m, own, market: own ? undefined : m.market_brands?.find((x) => x.brand === b) };
    }),
  );
  const twice = new Set(all.filter((x, i) => all.findIndex((y) => y.b === x.b) !== i).map((x) => x.b));
  const brands = all
    .filter((x) => !filter.trim() || x.b.toLocaleLowerCase().includes(filter.trim().toLocaleLowerCase()))
    .sort((a, b) => compare(a.b, b.b));
  // `b` is the brand the person picked; `pick` the description it stands for, when it is one of the home's own or
  // from the marketplace. Such a brand is not a way of connecting: what is off, or not working, is its module.
  const byBrand = async (m: Module, b: string, pick?: string) => {
    const named = pick ? m.name : b;
    let mod = m;
    if (!m.enabled) {
      // A program of the administrator's own and an app are turned on at their own switch, never from here.
      if (notOurs(m)) {
        toast({ tone: 'info', text: offText(m) });
        return;
      }
      if (!isAdmin.peek()) {
        toast({ tone: 'info', text: t('add.off', { how: named }) });
        return;
      }
      setBusy(m.id);
      await turnOn([m]);
      setBusy(null);
      mod = current(m.id) ?? m;
    }
    // A program of the administrator's own that is waited for: why, in HomeSM's words, and no conversation.
    if (waitedFor(mod)) {
      toast({ tone: 'info', text: t('modules.state.waiting'), detail: waitingText(mod) });
      return;
    }
    const f = flowsFor(mod, 'lan', 'add')[0];
    if (!f) {
      toast({ tone: 'warn', text: t('add.not_working', { how: named }), detail: waitingText(mod) });
      return;
    }
    // A description picked here is offered past the module's search, in its list.
    setOpen({ m: mod, f, pick, past: !!pick });
  };
  return (
    <>
      <AwayNotices how="lan" />
      <Card title={t('lan.found_title')} actions={results && <Button size="sm" variant="quiet" icon="refresh" onClick={search}>{t('lan.again')}</Button>}>
        {!results ? (
          <p class="cluster muted" role="status">
            <Spinner /> {t('lan.searching')}
          </p>
        ) : !sorted.length ? (
          <p class="muted">{t('lan.nothing')}</p>
        ) : (
          <div class="stack">
            {sorted.map(([key, { heading, own, list }]) => (
              <section class="stack-sm" key={key}>
                {own && <OwnProgram m={own} />}
                <h3 class="control-title">{heading}</h3>
                <div class="list">
                  {list.map(({ r, c }) => {
                    const here = added(r.m, c.id);
                    return (
                      <div class="row" key={`${r.m.id}/${c.id}`}>
                        <span class="row-icon">
                          <Icon name="wifi" size={18} />
                        </span>
                        <span class="row-text">
                          {/* Whose description it would be added with: its label, as on a brand, before the words the description and the device gave. */}
                          {c.description && <DescriptionLabel {...labelled(r.m, c.description)} />}
                          <span class="row-title">{c.title}</span>
                          {c.text && <span class="row-sub">{c.text}</span>}
                          {/* Its firmware is too old: shown with why, and not added. */}
                          {c.firmware_required && !here && (
                            <span class="row-sub too-old-words">
                              <TooOld need={c.firmware_required} on="adding" />
                            </span>
                          )}
                        </span>
                        {here ? (
                          <Pill tone="ok">{t('lan.added')}</Pill>
                        ) : c.firmware_required ? (
                          <Pill tone="warn">{t('firmware.too_old')}</Pill>
                        ) : (
                          <Button
                            size="sm"
                            icon="plus"
                            onClick={() => {
                              const resume = r.used ? undefined : r.step;
                              r.used = true;
                              setOpen({ m: r.m, f: r.f, resume, pick: c.id });
                            }}
                          >
                            {t('common.add')}
                          </Button>
                        )}
                      </div>
                    );
                  })}
                </div>
              </section>
            ))}
          </div>
        )}
      </Card>
      <Card title={t('lan.brand_title')}>
        <p class="muted small">{t('lan.brand_text')}</p>
        <TextField label={t('lan.brand_search')} value={filter} onValue={setFilter} type="search" />
        <div class="list brand-list">
          {brands.map(({ b, m, own, market }) => {
            // A brand of a program of one's own that is waited for opens nothing: it says why, as its notice does.
            const away = waitedFor(m);
            return (
              <button type="button" class="row row-link" key={`${m.id}/${b}`} onClick={() => byBrand(m, b, own?.description ?? market?.description)} disabled={busy === m.id || away}>
                <span class="row-text">
                  {/* HomeSM's label of whose it is stands before the brand an author wrote. */}
                  <OwnProgram m={m} />
                  <DescriptionLabel own={own} market={market} />
                  <span class="row-title">{b}</span>
                  {twice.has(b) && <span class="row-sub">{t('lan.brand_with', { name: m.name })}</span>}
                  {away && <span class="row-sub">{waitingText(m)}</span>}
                </span>
                {away ? <Pill tone="info">{t('modules.state.waiting')}</Pill> : busy === m.id ? <Spinner /> : <Icon name="right" size={16} class="row-chevron" />}
              </button>
            );
          })}
          {!brands.length && <p class="muted small">{t('lan.no_brand')}</p>}
        </div>
        {/* Someone may have described the device: the way to the marketplace, for whoever may install from it. */}
        {isAdmin.value && (
          <p class="muted small">
            {t('lan.market_text')} <Link href={`/settings/marketplace${filter.trim() ? `?q=${encodeURIComponent(filter.trim())}` : ''}`}>{t('lan.market_link')}</Link>
          </p>
        )}
      </Card>
      {open && <FlowDialog open={open} onClose={() => setOpen(null)} />}
    </>
  );
}

// ---------------------------------------------------------------- infrared, services, the home's own

/** Matter: a device is added with its setup code, through the module's own conversation, which
 * asks for the network when there are several. */
function MatterAdd() {
  const w = useWay('matter');
  const [open, setOpen] = useState<Open | null>(null);
  const flows = w.on.flatMap((m) => flowsFor(m, 'matter', 'add').map((f) => ({ m, f })));
  return (
    <>
      <Hold how="matter" w={w} />
      {w.on.length > 0 && (
        <Card title={t('matter.add_title')}>
          <p class="muted small">{t('matter.add_text')}</p>
          <FlowCards flows={flows} icon="link" onOpen={setOpen} />
        </Card>
      )}
      {open && <FlowDialog open={open} onClose={() => setOpen(null)} />}
    </>
  );
}

function InfraredAdd() {
  const w = useWay('infrared');
  const [open, setOpen] = useState<Open | null>(null);
  const flows = w.on.flatMap((m) => flowsFor(m, 'infrared').map((f) => ({ m, f })));
  const all = [...flows, ...w.on.flatMap((m) => (m.setup_flows ?? []).filter((f) => f.connects === 'infrared' && !f.purpose).map((f) => ({ m, f })))];
  return (
    <>
      <Hold how="infrared" w={w} />
      {w.on.length > 0 && (
        <Card title={t('ir.add_title')}>
          <p class="muted small">{t('ir.add_text')}</p>
          <FlowCards flows={all} icon="button" onOpen={setOpen} />
        </Card>
      )}
      {open && <FlowDialog open={open} onClose={() => setOpen(null)} />}
    </>
  );
}

function ServiceAdd() {
  const list = modulesFor('service');
  const [open, setOpen] = useState<Open | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const flows = list.filter(ready).flatMap((m) => flowsFor(m, 'service', 'add').map((f) => ({ m, f })));
  const off = list.filter((m) => !m.enabled);
  const turn = async (m: Module) => {
    setBusy(m.id);
    try {
      await turnOn([m]);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(null);
    }
  };
  return (
    <>
      <AwayNotices how="service" />
      {flows.length > 0 && <FlowCards flows={flows} icon="cloud" onOpen={setOpen} sub={(m) => m.name} />}
      {off.length > 0 && (
        <Card title={t('service.more')}>
          <div class="list">
            {off.map((m) => (
              <div class="row" key={m.id}>
                <span class="row-icon">
                  <Icon name="cloud" size={18} />
                </span>
                <span class="row-text">
                  <OwnProgram m={m} />
                  <span class="row-title">{m.name}</span>
                  {m.brands?.length ? <span class="row-sub">{m.brands.join(', ')}</span> : null}
                  {/* A program of the administrator's own and an app are turned on at their own switch, never from here. */}
                  {notOurs(m) && <span class="row-sub">{offText(m)}</span>}
                </span>
                {isAdmin.value && mayTurnOn(m) && (
                  <Button size="sm" busy={busy === m.id} onClick={() => turn(m)}>
                    {t('service.use')}
                  </Button>
                )}
              </div>
            ))}
          </div>
        </Card>
      )}
      {!flows.length && !off.length && !list.some(waitedFor) && <Empty icon="cloud" title={t('service.none')} />}
      {open && <FlowDialog open={open} onClose={() => setOpen(null)} />}
    </>
  );
}

function HomeAdd() {
  const [helper, setHelper] = useState(false);
  const [newList, setNewList] = useState(false);
  const [newCalendar, setNewCalendar] = useState(false);
  const [open, setOpen] = useState<Open | null>(null);
  const flows = modulesFor('home')
    .filter(ready)
    .flatMap((m) => flowsFor(m, 'home', 'add').map((f) => ({ m, f })));
  return (
    <>
      <div class="flow-list">
        <button type="button" class="flow-card" onClick={() => setHelper(true)}>
          <span class="row-icon">
            <Icon name="sliders" />
          </span>
          <span class="row-text">
            <span class="row-title">{t('helper.add')}</span>
            <span class="row-sub">{t('helper.card_text')}</span>
          </span>
          <Icon name="right" size={16} class="row-chevron" />
        </button>
        <button type="button" class="flow-card" onClick={() => setNewList(true)}>
          <span class="row-icon">
            <Icon name="list" />
          </span>
          <span class="row-text">
            <span class="row-title">{t('list.new')}</span>
            <span class="row-sub">{t('list.new_text')}</span>
          </span>
          <Icon name="right" size={16} class="row-chevron" />
        </button>
        <button type="button" class="flow-card" onClick={() => setNewCalendar(true)}>
          <span class="row-icon">
            <Icon name="calendar" />
          </span>
          <span class="row-text">
            <span class="row-title">{t('cal.new')}</span>
            <span class="row-sub">{t('cal.new_text')}</span>
          </span>
          <Icon name="right" size={16} class="row-chevron" />
        </button>
      </div>
      {flows.length > 0 && <FlowCards flows={flows} icon="chip" onOpen={setOpen} />}
      {/* A program of the administrator's own that is waited for: why its card is not here. */}
      <AwayNotices how="home" />
      {/* A program of the administrator's own that is off: why its card is not here, and where its switch is. */}
      {modulesFor('home')
        .filter(ownOff)
        .map((m) => (
          <OwnOff key={m.id} m={m} />
        ))}
      {helper && <HelperDialog onClose={() => setHelper(false)} />}
      {newList && <ListDialog onClose={() => setNewList(false)} />}
      {newCalendar && <CalendarDialog onClose={() => setNewCalendar(false)} />}
      {open && <FlowDialog open={open} onClose={() => setOpen(null)} />}
    </>
  );
}

const VIEWS: Record<How, () => preact.JSX.Element> = {
  zigbee: ZigbeeAdd,
  zwave: ZwaveAdd,
  matter: MatterAdd,
  bluetooth: BluetoothAdd,
  lan: LanAdd,
  infrared: InfraredAdd,
  service: ServiceAdd,
  home: HomeAdd,
};

const TITLES: Record<How, () => string> = {
  zigbee: () => t('add.zigbee'),
  zwave: () => t('add.zwave'),
  matter: () => t('add.matter'),
  bluetooth: () => t('add.bluetooth'),
  lan: () => t('add.lan'),
  infrared: () => t('add.infrared'),
  service: () => t('add.service'),
  home: () => t('add.home'),
};

/** One way of connecting. */
export function AddHowPage({ params }: { params: { how?: string } }) {
  useTopics('modules', 'devices', 'places', 'operations');
  const how = params.how;
  if (!isHow(how) || !may('configure'))
    return (
      <div class="page">
        <Empty icon="search" title={t('page.not_found')} />
      </div>
    );
  const View = VIEWS[how];
  // A demo connects nothing: the page shows what a home of one's own connects this way.
  const others = demo.value && how !== 'home' ? modulesFor(how).filter((m) => m.available === false) : [];
  return (
    <div class="page">
      <PageHead title={TITLES[how]()} back="/add" />
      <WhichHome />
      {!modules.value ? <div aria-busy="true" /> : others.length > 0 ? <Catalogue list={others} /> : <View />}
    </div>
  );
}
