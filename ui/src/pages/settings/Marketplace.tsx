// Settings › Marketplace, for administrators: what can be added to the home
// from HomeSM's marketplace (docs/contracts/api.md, "The marketplace").
// The core reads the catalogue; this page reads the core and loads nothing
// from the internet. The list, with when it was last fetched and the reason
// when it could not be; an app that is in no list, added from its link on
// GitHub; an item's page; Install and Update behind a question that says
// what the item contacts, what an app may do, or for a card what it is
// given; Remove; the cards of one's own (OwnCards.tsx); and the warning
// about a withdrawn version, a blocked item and an app the home stopped.
//
// A demo shows the list its story brought, and refuses what is asked of it
// like every other change; one without a list says what the page is for
// (demo/InYourHome.tsx).
//
// An item's label says who made it (MarketLabel.tsx). It is drawn before
// any text an author wrote.
// Loaded when first opened.
import { Fragment } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { Link, useLocation } from 'wouter-preact';
import { ApiError, request } from '../../api/client';
import type { components } from '../../api/schema';
import { writtenSaid } from '../../describe/said';
import { confirm, Dialog } from '../../kit/dialog';
import { Icon, type IconName } from '../../kit/icons';
import { Button, Card, Empty, PageHead, Pill, Segmented, Spinner, TextField } from '../../kit/kit';
import { lazyPart } from '../../kit/lazy';
import { errorText } from '../../state/errors';
import { technical } from '../../state/menu';
import { demo } from '../../state/system';
import { toast } from '../../state/toasts';
import { bytes, dateTime, duration, list as listed, relative } from '../../text/format';
import { capName } from '../../text/names';
import { has, t, tx } from '../../text/t';
import { cameOtherwise, hostOf, installedLabel, ItemLabel, itemPage, type Item, type Market } from './MarketLabel';
import { OwnCards } from './OwnCards';
import '../../styles/pages.css';

type Preview = components['schemas']['MarketPreview'];
type Reach = components['schemas']['MarketReach'];
type LinkLook = components['schemas']['MarketLink'];
type Kind = Item['kind'];
type Version = Item['versions'][number];

const KINDS: Kind[] = ['device_descriptions', 'recipe', 'look', 'page', 'card', 'module', 'other'];
const ICON: Record<Kind, IconName> = { device_descriptions: 'plug', recipe: 'book', look: 'sparkles', page: 'page', card: 'layers', module: 'sliders', other: 'list' };
const PATH = '/settings/marketplace';
/** Pages made by others: what one asks for, and adding one to one's own home screen. */
const PageAsks = lazyPart(() => import('../../home/edit/shared-pages').then((m) => m.PageAsks));
const UsePage = lazyPart(() => import('../../home/edit/shared-pages').then((m) => m.UsePage));
const InYourHome = lazyPart(() => import('../../demo/InYourHome').then((m) => m.InYourHome));
/** Whether this browser was shown the notice about community items. */
const NOTICE_KEY = 'homesm.market.community_notice';

const itemPath = (id: string) => `/marketplace/items/${encodeURIComponent(id)}`;
/** An app: a program from someone else, which the home runs as a module (docs/contracts/apps.md). */
const isApp = (i: Pick<Item, 'kind'>) => i.kind === 'module';
/** An item of a kind this version installs nothing of is not offered: it is shown only when it is installed. */
const offered = (i: Item) => i.not_installable !== 'kind' || !!i.installed;
/** An error of the marketplace in its own words, those for an app first when it is about one, else as every error is said. */
export function said(e: unknown, app = false): string {
  if (app && e instanceof ApiError && has(`market.app_error.${e.code}`)) {
    const text = tx(`market.app_error.${e.code}`, '', { wait: duration(e.retryAfter ?? 60) });
    return technical.peek() && e.detail ? `${text} (${e.detail})` : text;
  }
  if (!(e instanceof ApiError) || (e.code === 'limit_reached' && e.limit !== 'installed_items' && e.limit !== 'catalogue_reads')) return errorText(e);
  const key = e.code === 'limit_reached' ? `market.error.limit.${e.limit}` : `market.error.${e.code}`;
  if (!has(key)) return errorText(e);
  let text = t(key, { wait: duration(e.retryAfter ?? 60) });
  // HomeSM's own check refused a description of it: a shorter general line
  // that says its author can change it, then why, in the sentence Share
  // shows for the same code, unless Install has one of its own for it (a
  // host written out, which an Official item may do). A value the rule of
  // how a value is written refuses is said in the rule's sentence with its
  // field and line, as Share and the editor say it.
  const r = e.refusal;
  const rule = r ? writtenSaid(r.sentence, r.at) : '';
  const why = r ? rule || tx(`market.refused.code.${r.code}`, '') || tx(`share.code.${r.code}`, '') : '';
  if (r && why) {
    const where = rule && r.line ? t('market.refused_in_line', { file: r.file, line: r.line, why }) : t('market.refused_in', { file: r.file, why });
    text = `${t('market.error.item_refused_code')}\n${where}`;
  }
  return technical.peek() && e.detail ? `${text} (${e.detail})` : text;
}

/** The marketplace as the core has it, read when shown; `load` reads it again. */
function useMarket() {
  const [market, setMarket] = useState<Market | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = () =>
    request<Market>('GET', '/marketplace').then(
      (m) => (setMarket(m), setError(null)),
      (e) => setError(errorText(e)),
    );
  useEffect(() => void load(), []);
  return { market, setMarket, error, load };
}

/** How much memory an app says it takes. */
const Memory = ({ item }: { item: Item }) => (item.memory_mib === undefined ? null : <p class="muted small">{t('market.memory', { amount: bytes(item.memory_mib * 1024 * 1024) })}</p>);

/** Where an installed item is used from, in one sentence. */
const goesTo = (item: Item) => tx(`market.goes.${item.kind}`, '');

/** The pills of an item in the list and on its page. */
function Marks({ item }: { item: Item }) {
  const i = item.installed;
  return (
    <>
      {(i?.stopped || item.blocked || i?.withdrawn) && (
        <Pill tone="warn" icon="warn">
          {t(i?.stopped ? 'market.stopped' : item.blocked ? 'market.blocked' : 'market.withdrawn')}
        </Pill>
      )}
      {i && !i.withdrawn && i.update && <Pill tone="accent">{t('market.update_to', { version: i.update })}</Pill>}
      {i && <Pill tone="ok">{t('market.installed_version', { version: i.version })}</Pill>}
      {cameOtherwise(item) && <Pill tone="warn">{t('market.installed_other')}</Pill>}
      {!i && !item.installable && item.not_installable === 'version' && <Pill>{t('market.not_this_version')}</Pill>}
      {!i && !item.installable && item.not_installable === 'machine' && <Pill>{t('market.not_this_machine')}</Pill>}
    </>
  );
}

/** Why there is no list, in words; nothing when there is one. */
function WhyEmpty({ market, onRead, busy }: { market: Market; onRead: () => void; busy: boolean }) {
  if (market.state === 'ready') return null;
  const again = (
    <Button icon="refresh" busy={busy} onClick={onRead}>
      {t('market.read_again')}
    </Button>
  );
  const next = market.next_read ? t('market.next_read', { when: relative(market.next_read) }) : '';
  if (market.state === 'refused')
    return (
      <Empty icon="shield" title={t('market.refused_title')} action={again}>
        {tx(`market.refused.${market.failure?.refused ?? 'document'}`, t('market.refused.document'))} {next}
      </Empty>
    );
  return (
    <Empty icon="wifi" title={t('market.unreachable_title')} action={again}>
      {failedText(market)} {next}
    </Empty>
  );
}

/** Why the list could not be fetched: the host answered without one, or could not be reached. */
const failedText = (market: Market) =>
  market.failure?.why === 'answered' ? t('market.answered_text', { status: String(market.failure.status ?? '') }) : t('market.unreachable_text');

/** For people who asked for technical details: the address, the times, the core's own words. */
function Technical({ market }: { market: Market }) {
  if (!technical.value) return null;
  return (
    <dl class="kv">
      {market.source && (
        <>
          <dt>{t('market.source')}</dt>
          <dd class="mono">{market.source}</dd>
        </>
      )}
      {market.issued && (
        <>
          <dt>{t('market.issued')}</dt>
          <dd>{dateTime(market.issued)}</dd>
        </>
      )}
      {market.failure?.detail && (
        <>
          <dt>{t('market.failure')}</dt>
          <dd>{market.failure.detail}</dd>
        </>
      )}
    </dl>
  );
}

/** Reads the catalogue again and says how it went. */
function useRead(setMarket: (m: Market) => void) {
  const [busy, setBusy] = useState(false);
  const read = async () => {
    setBusy(true);
    try {
      const m = await request<Market>('POST', '/marketplace/refresh');
      setMarket(m);
      if (m.state === 'ready' && !m.failure) toast({ tone: 'ok', text: t('market.read_done') });
    } catch (e) {
      toast({ tone: 'warn', text: said(e) });
    } finally {
      setBusy(false);
    }
  };
  return { busy, read };
}

export function MarketplaceSection() {
  const { market, setMarket, error } = useMarket();
  const { busy, read } = useRead(setMarket);
  const [kind, setKind] = useState<Kind | 'all' | 'installed'>('all');
  // What the person looks for: "Add a device" hands on what was typed there.
  const [query, setQuery] = useState(() => new URLSearchParams(location.search).get('q') ?? '');
  const [linking, setLinking] = useState(false);
  if (!market)
    return (
      <Card title={t('settings.marketplace')}>
        {error ? (
          <p class="field-error" role="alert">
            {error}
          </p>
        ) : (
          <Spinner label={t('common.loading')} />
        )}
      </Card>
    );
  if (market.state === 'demo') return <InYourHome page="marketplace" />;
  const items = market.items.filter(offered);
  const host = hostOf(market);
  const kinds = KINDS.filter((k) => items.some((i) => i.kind === k));
  const anyInstalled = items.some((i) => i.installed);
  const words = query.trim().toLocaleLowerCase().split(/\s+/).filter(Boolean);
  const matches = (i: Item) => words.every((w) => `${i.name} ${i.summary ?? ''}`.toLocaleLowerCase().includes(w));
  const shown = items.filter((i) => (kind === 'all' || (kind === 'installed' ? !!i.installed : i.kind === kind)) && matches(i));
  return (
    <>
    <Card
      title={t('settings.marketplace')}
      actions={
        market.state === 'ready' && (
          <Button size="sm" icon="refresh" busy={busy} onClick={() => void read()}>
            {t('market.read_again')}
          </Button>
        )
      }
    >
      <p class="muted small">{t('market.intro')}</p>
      {market.state === 'ready' && market.read && (
        <p class="muted small market-read" title={dateTime(market.read)}>
          {t('market.read_when', { when: relative(market.read) })}
        </p>
      )}
      {market.state === 'ready' && market.failure && (
        <div class="notice tone-warn" role="status">
          <Icon name="warn" />
          <div class="notice-body">
            <span>
              {market.failure.why === 'refused' ? tx(`market.refused.${market.failure.refused ?? 'document'}`, t('market.refused.document')) : failedText(market)}{' '}
              {t('market.kept_list')}
            </span>
          </div>
        </div>
      )}
      {market.official_source === false && (
        <div class="notice tone-warn" role="status">
          <Icon name="warn" />
          <div class="notice-body">
            <span>{t('market.other_source_notice', { host: host || '?' })}</span>
          </div>
        </div>
      )}
      <WhyEmpty market={market} onRead={() => void read()} busy={busy} />
      <Technical market={market} />
      {/* A demo's core says nothing of apps from elsewhere: the button is there to see, and what it asks is refused. */}
      {(market.apps || market.share_app_address || demo.value) && (
        <div class="cluster">
          {(market.apps || demo.value) && (
            <Button size="sm" icon="link" onClick={() => setLinking(true)}>
              {t('market.link')}
            </Button>
          )}
          {market.share_app_address && (
            <a class="btn btn-quiet btn-sm" href={market.share_app_address} target="_blank" rel="noopener noreferrer">
              <Icon name="globe" size={16} />
              <span class="btn-label">{t('market.share_app')}</span>
            </a>
          )}
        </div>
      )}
      {items.length > 0 && market.state !== 'ready' && <h3 class="control-title">{t('market.installed_here')}</h3>}
      {market.state === 'ready' && (kinds.length > 1 || anyInstalled) && (
        <Segmented
          label={t('market.show')}
          value={kind}
          onChange={setKind}
          options={[
            { value: 'all', label: t('market.all') },
            ...kinds.map((k) => ({ value: k, label: t(`market.kind.${k}`) })),
            ...(anyInstalled ? [{ value: 'installed' as const, label: t('market.installed') }] : []),
          ]}
        />
      )}
      {market.state === 'ready' && items.length > 0 && <TextField label={t('market.search')} value={query} onValue={setQuery} type="search" />}
      {market.state === 'ready' && !items.length && <p class="muted">{t('market.none')}</p>}
      {market.state === 'ready' && items.length > 0 && !shown.length && <p class="muted">{t('market.none_found')}</p>}
      {shown.length > 0 && (
        <div class="list">
          {shown.map((i) => (
            <Link href={itemPage(i.id)} class="row row-link market-row" key={i.id}>
              <span class="row-icon">
                <Icon name={ICON[i.kind]} size={18} />
              </span>
              <span class="row-text">
                {/* The label first: nothing an author wrote stands before it. */}
                <ItemLabel item={i} host={host} />
                <span class="row-title">{i.name}</span>
                <span class="row-sub">
                  {[t(`market.kind_one.${i.kind}`), i.summary].filter(Boolean).join(' · ')}
                  {(i.installed || !i.installable) && (
                    <span class="market-marks">
                      <Marks item={i} />
                    </span>
                  )}
                </span>
              </span>
              <Icon name="right" size={16} class="row-chevron" />
            </Link>
          ))}
        </div>
      )}
      {linking && <LinkDialog market={market} onClose={() => setLinking(false)} />}
    </Card>
    {!demo.value && <OwnCards />}
    </>
  );
}

/** What was found at an app's address on GitHub, for the question before it is installed from there. */
interface FromLink {
  address: string;
  preview: Preview;
}

/** Whether the version a look at an app's address found is the one installed here. */
const isNewest = (look: LinkLook) => !!look.preview && look.preview.installed === look.preview.version;

/**
 * Adds an app that is in no list: its address on GitHub, then the question
 * every app is installed behind. One the list holds, and one whose newest
 * version is installed already, open on their page.
 */
function LinkDialog({ market, onClose }: { market: Market; onClose: () => void }) {
  const [, go] = useLocation();
  const [address, setAddress] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [found, setFound] = useState<LinkLook | null>(null);
  const look = async () => {
    const at = address.trim();
    if (!at || busy) return;
    setBusy(true);
    setError(null);
    try {
      const r = await request<LinkLook>('POST', '/marketplace/link', { address: at });
      if (r.listed || !r.preview || isNewest(r)) {
        toast({ tone: 'info', text: r.listed || !r.preview ? t('market.link.listed', { name: r.item.name }) : t('market.link.newest') });
        go(itemPage(r.item.id));
        return;
      }
      setFound(r);
    } catch (x) {
      setError(said(x, true));
    }
    setBusy(false);
  };
  if (found?.preview)
    return (
      <InstallDialog
        item={found.item}
        version={found.preview.version}
        market={market}
        link={{ address: address.trim(), preview: found.preview }}
        onClose={onClose}
        onStale={() => undefined}
        onDone={(i) => {
          toast({ tone: 'ok', text: t(found.item.installed ? 'market.updated' : 'market.installed_done', { name: i.name }) });
          go(itemPage(i.id));
        }}
      />
    );
  return (
    <Dialog
      open
      onClose={onClose}
      onSubmit={() => void look()}
      title={t('market.link.title')}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button variant="primary" type="submit" busy={busy} disabled={!address.trim()}>
            {t('market.link.look')}
          </Button>
        </>
      }
    >
      <TextField
        label={t('market.link.address')}
        placeholder="https://github.com/name/app"
        value={address}
        onValue={(v) => {
          setAddress(v);
          setError(null);
        }}
        error={error ?? undefined}
        inputMode="url"
        autocomplete="off"
        spellcheck={false}
        maxLength={300}
        autofocus
      />
    </Dialog>
  );
}

/** Whether a refusal changed what is installed: something a person changed left the item's record, so the list is read again. */
const leftRecord = (e: unknown) => e instanceof ApiError && e.code === 'changed_since';
/** Whether a refusal says that the list on the page is no longer the one the core holds: it was read again, or names another file now. */
const listMoved = (e: unknown) => e instanceof ApiError && (e.code === 'catalogue_changed' || e.code === 'item_changed');

/** One line of what a description reaches, in plain words. */
const reachText = (r: Reach) => tx(`market.reach.${r.what}`, t('market.reach.other', { what: r.what, name: r.name }), { name: r.name, host: r.name, header: r.header ?? '' });

function ReachList({ reach }: { reach: Reach[] }) {
  if (!reach.length) return <p>{t('market.reach.none')}</p>;
  return (
    <ul class="stack-sm market-reach">
      {reach.map((r) => (
        <li key={`${r.what}/${r.name}/${r.detail ?? ''}`}>
          {reachText(r)}
          {/* What else an entry asks of a device, as its author wrote it: a pattern and TXT values, shown as code. */}
          {r.what === 'looks_for' && r.detail && (
            <>
              {' '}
              {t('market.reach.looks_for_detail')} <code>{r.detail}</code>
            </>
          )}
        </li>
      ))}
    </ul>
  );
}

/** An app is a program from someone else, with the rights HomeSM has: said before it is installed, but for one HomeSM made. */
const AppNotice = ({ item }: { item: Item }) =>
  item.label === 'official' ? null : (
    <div class="notice tone-warn" role="note">
      <Icon name="warn" />
      <div class="notice-body">{t(item.label === 'unlisted' ? 'market.app.unlisted' : 'market.app.community')}</div>
    </div>
  );

/** What a version contacts, as the core found it in the version's own file; for an update, what changes. */
function ReachOf({ item, preview }: { item: Item; preview: Preview }) {
  if (item.kind === 'recipe' || !preview.descriptions.length) return <p>{t('market.reach.recipe')}</p>;
  const several = preview.descriptions.length > 1;
  return (
    <>
      {preview.reach_changed && (
        <div class="notice tone-warn" role="alert">
          <Icon name="warn" />
          <div class="notice-body">
            <strong>{t('market.reach_changed_title')}</strong>
            <span>{t('market.reach_changed_text')}</span>
          </div>
        </div>
      )}
      {preview.descriptions.map((d) => (
        <div class="stack-sm" key={d.id}>
          {several && <p class="mono small">{d.id}</p>}
          {d.changed && d.was && (
            <>
              <p class="muted small">{t('market.reach_was', { version: preview.installed ?? '' })}</p>
              <ReachList reach={d.was} />
              <p class="muted small">{t('market.reach_now')}</p>
            </>
          )}
          {d.changed && !d.was && <p class="muted small">{t('market.reach_new')}</p>}
          <ReachList reach={d.reach} />
          {/* Devices added long ago run with this description at once: said before it is installed. */}
          {(d.replaces_built_in || d.devices) && (
            <div class="notice tone-warn" role="status">
              <Icon name="warn" />
              <div class="notice-body">
                {d.replaces_built_in && <span>{t('market.built_in')}</span>}
                {d.devices ? <span>{t('market.devices_use', { count: d.devices })}</span> : null}
              </div>
            </div>
          )}
        </div>
      ))}
      {preview.installed && !preview.reach_changed && <p class="muted small">{t('market.reach_same')}</p>}
    </>
  );
}

/** What a card is given and whether it switches it, as its own file says; then what holds it. */
function CardOf({ doc }: { doc: NonNullable<Preview['card']> }) {
  return (
    <>
      <ul class="stack-sm market-reach">
        {(doc.devices ?? []).map((d) => (
          <li key={d.id}>{t(d.many ? 'market.card.given_many' : 'market.card.given', { name: d.name, what: capName(d.capability) })}</li>
        ))}
        {!doc.devices?.length && <li>{t('market.card.given_none')}</li>}
        <li>{t(doc.controls ? 'market.card.controls' : 'market.card.reads')}</li>
      </ul>
      <p class="muted small">{t('market.card.held')}</p>
    </>
  );
}

/** Whether the notice about community items is still to be shown: once in this browser, and not in a home that has such an item already. An app, a card and a page say what they are in their question, each time. */
function noticeDue(item: Item, market: Market | null): boolean {
  const due = (i: Item) => i.label !== 'official' && !isApp(i) && i.kind !== 'card' && i.kind !== 'page';
  if (!due(item) || market?.items.some((i) => i.installed && due(i))) return false;
  try {
    return localStorage.getItem(NOTICE_KEY) !== '1';
  } catch {
    return true;
  }
}

/**
 * Asks before a version is installed, in place of the installed one when
 * there is one. The label first; then what the item contacts, or what an app
 * asks for, which the core reads from the version's own file before anything
 * is saved; and for a version that changes it, the change. Before the first
 * community item that is data, a short notice comes first. With `link` the
 * app is in no list: the core looked at its repository, and installs it from
 * there.
 */
export function InstallDialog({ item, version, market, link, onClose, onDone, onStale }: { item: Item; version: string; market: Market | null; link?: FromLink; onClose: () => void; onDone: (i: Item) => void; onStale: () => void }) {
  const [notice, setNotice] = useState(() => noticeDue(item, market));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [preview, setPreview] = useState<Preview | null>(link?.preview ?? null);
  const [failed, setFailed] = useState<string | null>(null);
  // The install was refused for the item itself: the same install would be refused again.
  const [final, setFinal] = useState(false);
  const over = item.installed;
  const app = isApp(item);
  const host = hostOf(market);
  const refused = !!failed || !!error;
  useEffect(() => {
    if (notice || link) return;
    let gone = false;
    request<Preview>('POST', `${itemPath(item.id)}/preview`, { version }).then(
      (p) => !gone && setPreview(p),
      (e) => {
        if (gone) return;
        setFailed(said(e, app));
        if (listMoved(e)) onStale();
      },
    );
    return () => {
      gone = true;
    };
  }, [notice, item.id, version]);
  const understood = () => {
    try {
      localStorage.setItem(NOTICE_KEY, '1');
    } catch {
      /* shown again next time */
    }
    setNotice(false);
  };
  const go = async () => {
    setBusy(true);
    setError(null);
    setFinal(false);
    try {
      // The file that was shown is the one that is installed: its name goes with the request.
      const shown = { version, sha256: preview?.sha256, ...(preview?.reach_changed ? { confirm_reach: true } : {}) };
      onDone(link ? await request<Item>('POST', '/marketplace/link/install', { address: link.address, ...shown }) : await request<Item>('POST', `${itemPath(item.id)}/install`, shown));
    } catch (e) {
      setError(said(e, app));
      setFinal(e instanceof ApiError && e.code === 'item_refused');
      setBusy(false);
      if (leftRecord(e) || listMoved(e)) onStale();
      // What was shown is not what the list names any more: the question is asked anew from the item's page.
      if (listMoved(e)) setPreview(null);
    }
  };
  if (notice)
    return (
      <Dialog
        open
        onClose={onClose}
        title={t('market.notice_title')}
        footer={
          <>
            <Button onClick={onClose}>{t('common.cancel')}</Button>
            <Button variant="primary" onClick={understood}>
              {t('market.notice_yes')}
            </Button>
          </>
        }
      >
        <p>{t('market.notice_text_1')}</p>
        <p>{t('market.notice_text_2')}</p>
      </Dialog>
    );
  return (
    <Dialog
      open
      onClose={onClose}
      title={over ? t('market.update_question', { version }) : t(app ? 'market.app.install_title' : 'market.install_title')}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button variant="primary" busy={busy} disabled={!preview || !!failed || final} onClick={() => void go()}>
            {over ? t('market.change_yes', { version }) : t('market.install')}
          </Button>
        </>
      }
    >
      <ItemLabel item={item} host={host} />
      <p class="market-name">
        <strong>{item.name}</strong>
        <span class="muted small"> {t('market.version_line', { version })}</span>
      </p>
      {/* "This item contacts" stands only above what it contacts; a refusal stands alone. */}
      {preview && !app && <h3 class="control-title">{t(preview.card ? 'market.card.title' : preview.page ? 'market.page.title' : 'market.reach_title')}</h3>}
      {!preview && !refused && <Spinner label={t('market.reach_loading')} />}
      {failed && (
        <p class="field-error market-error" role="alert">
          {failed}
        </p>
      )}
      {preview && (preview.card ? <CardOf doc={preview.card} /> : preview.page ? <PageAsks doc={preview.page} /> : app ? !refused && <AppNotice item={item} /> : <ReachOf item={item} preview={preview} />)}
      {/* What installing does is not said after "Nothing was installed". */}
      {!refused && tx(`market.will.${item.kind}`, '') && <p class="muted small">{tx(`market.will.${item.kind}`, '')}</p>}
      {!refused && over && <p class="muted small">{t('market.change_text', { version: over.version })}</p>}
      {error && (
        <p class="field-error market-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

/** Whether a version can be installed now in place of what is there. */
const canInstall = (item: Item, v: Version) => item.installable && v.fits && !v.withdrawn && v.version !== item.installed?.version;

function ItemView({ item, market, onChanged, onReload }: { item: Item; market: Market; onChanged: (i: Item) => void; onReload: () => void }) {
  // The version the install question is open for.
  const [asking, setAsking] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // An app that is in no list: what its repository was found to hold.
  const [found, setFound] = useState<{ item: Item; link: FromLink } | null>(null);
  const [checking, setChecking] = useState(false);
  // A page made by others, being added to one's own home screen.
  const [using, setUsing] = useState(false);
  const [, goTo] = useLocation();
  const i = item.installed;
  const app = isApp(item);
  const repository = item.repository && `https://github.com/${item.repository}`;
  /** Reads the app's repository again, and asks before a newer version is installed. */
  const check = async () => {
    if (!repository) return;
    setChecking(true);
    try {
      const r = await request<LinkLook>('POST', '/marketplace/link', { address: repository });
      if (r.listed || !r.preview) {
        toast({ tone: 'info', text: t('market.link.listed', { name: r.item.name }) });
        onReload();
      } else if (isNewest(r)) toast({ tone: 'ok', text: t('market.link.newest') });
      else setFound({ item: r.item, link: { address: repository, preview: r.preview } });
    } catch (e) {
      toast({ tone: 'warn', text: said(e, true) });
      if (e instanceof ApiError && (e.code === 'owner_changed' || e.code === 'withdrawn')) onReload();
    } finally {
      setChecking(false);
    }
  };
  const done = (next: Item) => {
    setAsking(null);
    setFound(null);
    onChanged(next);
    toast({ tone: 'ok', text: t(i ? 'market.updated' : 'market.installed_done', { name: item.name }) });
    // What a page shows is asked for next, without looking for it on the home screen first.
    if (item.kind === 'page' && !i) setUsing(true);
  };
  const host = hostOf(market);
  const offeredVersion = item.versions.find((v) => v.version === item.offered);
  const remove = async () => {
    if (!(await confirm({ title: t('market.remove_title', { name: item.name }), text: tx(`market.remove_text.${item.kind}`, t('market.remove_text')), yes: t('common.remove'), danger: true }))) return;
    setBusy(true);
    try {
      await request<void>('DELETE', itemPath(item.id));
      toast({ tone: 'ok', text: t('market.removed', { name: item.name }) });
      onReload();
    } catch (e) {
      toast({ tone: 'warn', text: said(e, app) });
      if (leftRecord(e)) onReload();
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="stack">
      <Card>
        {/* The label first: nothing an author wrote stands before it. */}
        <ItemLabel item={item} host={host} />
        {item.label === 'official' && item.tested_with?.length ? (
          <p class="muted small market-tested">
            {t('market.tested_with')} {listed(item.tested_with)}
          </p>
        ) : null}
        <h2 class="market-name">{item.name}</h2>
        <p class="muted small">{t(`market.kind_one.${item.kind}`)}</p>
        {item.summary && <p>{item.summary}</p>}
        {(i || !item.installable) && (
          <div class="market-marks">
            <Marks item={item} />
          </div>
        )}
        {item.blocked && (
          <div class="notice tone-warn" role="alert">
            <Icon name="warn" />
            <div class="notice-body">
              <strong>{t(i?.stopped ? 'market.blocked_stopped' : i ? 'market.blocked_here' : 'market.why_not.blocked')}</strong>
              {item.blocked.reason && <span>{t('market.withdrawn_reason', { reason: item.blocked.reason })}</span>}
            </div>
          </div>
        )}
        {i?.withdrawn && !item.blocked && (
          <div class="notice tone-warn" role="alert">
            <Icon name="warn" />
            <div class="notice-body">
              <strong>{t(i.stopped ? 'market.withdrawn_stopped' : 'market.withdrawn_title', { version: i.version })}</strong>
              {i.withdrawn.reason && <span>{t('market.withdrawn_reason', { reason: i.withdrawn.reason })}</span>}
              <span>{i.update ? t('market.withdrawn_update', { version: i.update }) : item.offered && item.offered !== i.version ? t('market.withdrawn_other', { version: item.offered }) : t('market.withdrawn_none')}</span>
            </div>
          </div>
        )}
        {i?.new_owner && (
          <div class="notice tone-warn" role="status">
            <Icon name="info" />
            <div class="notice-body">{t('market.new_owner')}</div>
          </div>
        )}
        {/* What is installed came under another label than the list gives the item now: it is shown as what it was. */}
        {i && cameOtherwise(item) && (
          <div class="notice tone-warn" role="status">
            <Icon name="warn" />
            <div class="notice-body">
              <span>{t('market.installed_under')}</span>
              <ItemLabel item={installedLabel(i, item.repository)} host={host} />
            </div>
          </div>
        )}
        {!item.installable && !item.blocked && !i?.new_owner && <p class="muted">{t(item.label === 'unlisted' && item.not_installable === 'unlisted' ? 'market.link.asked' : `market.why_not.${item.not_installable ?? 'kind'}`)}</p>}
        {i && !i.stopped && goesTo(item) && (
          <p class="muted small">
            {goesTo(item)}{' '}
            {item.kind === 'device_descriptions' && <Link href="/add/lan">{t('market.open_add')}</Link>}
            {item.kind === 'recipe' && <Link href="/automation/recipes">{t('market.open_recipes')}</Link>}
            {item.kind === 'card' && <Link href="/">{t('market.open_home')}</Link>}
            {app && (
              <>
                <Link href="/add">{t('market.open_add')}</Link> · <Link href="/modules">{t('modules.title')}</Link>
              </>
            )}
          </p>
        )}
        <div class="form-actions">
          {i && item.kind === 'page' && (
            <Button variant={i.update ? 'secondary' : 'primary'} icon="plus" onClick={() => setUsing(true)}>
              {t('market.use_page')}
            </Button>
          )}
          {!i && item.installable && item.offered && (
            <Button variant="primary" icon="plus" onClick={() => setAsking(item.offered!)}>
              {t('market.install')}
            </Button>
          )}
          {i?.update && (
            <Button variant="primary" icon="arrowup" onClick={() => setAsking(i.update!)}>
              {t('market.update_to', { version: i.update })}
            </Button>
          )}
          {i && !i.update && item.offered && offeredVersion && canInstall(item, offeredVersion) && (
            <Button variant={i.withdrawn ? 'primary' : 'secondary'} onClick={() => setAsking(item.offered!)}>
              {t('market.install_version', { version: item.offered })}
            </Button>
          )}
          {i && app && item.label === 'unlisted' && !i.new_owner && !item.blocked && market.apps && (
            <Button icon="refresh" busy={checking} onClick={() => void check()}>
              {t('market.link.check')}
            </Button>
          )}
          {i && (
            <Button icon="trash" busy={busy} onClick={() => void remove()}>
              {t('common.remove')}
            </Button>
          )}
        </div>
      </Card>
      <Card title={t('market.about')}>
        <dl class="kv">
          <dt>{t('market.made_by')}</dt>
          <dd>
            <ItemLabel item={item} host={host} />
          </dd>
          {/* The authors a demo's story names are invented: they have no page. */}
          {item.label === 'community' && item.author?.url && !demo.value && (
            <>
              <dt>{t('market.author_page')}</dt>
              <dd>
                <a href={item.author.url} target="_blank" rel="noopener noreferrer">
                  {item.author.url}
                </a>
              </dd>
            </>
          )}
          {repository && (
            <>
              <dt>{t('market.repository')}</dt>
              <dd>
                <a href={repository} target="_blank" rel="noopener noreferrer">
                  {repository}
                </a>
              </dd>
            </>
          )}
          <dt>{t('market.licence')}</dt>
          <dd>{item.licence}</dd>
          {item.source && item.source.toLowerCase().replace(/\/$/, '') !== repository && (
            <>
              <dt>{t('market.source_code')}</dt>
              <dd>
                <a href={item.source} target="_blank" rel="noopener noreferrer">
                  {item.source}
                </a>
              </dd>
            </>
          )}
          {item.support && (
            <>
              <dt>{t('market.report')}</dt>
              <dd>
                <a href={item.support} target="_blank" rel="noopener noreferrer">
                  {item.support}
                </a>
              </dd>
            </>
          )}
          {item.languages?.length ? (
            <>
              <dt>{t('market.languages')}</dt>
              <dd>{listed(item.languages)}</dd>
            </>
          ) : null}
          {i && (
            <>
              <dt>{t('market.installed')}</dt>
              <dd>{t('market.installed_when', { version: i.version, when: dateTime(i.at) })}</dd>
            </>
          )}
          {technical.value && (
            <>
              <dt>{t('market.id')}</dt>
              <dd class="mono">{item.id}</dd>
            </>
          )}
          {technical.value &&
            i?.files.map((f) => (
              <Fragment key={f.path}>
                <dt class="mono">{f.path}</dt>
                <dd class="mono">{f.as}</dd>
              </Fragment>
            ))}
        </dl>
        <Memory item={item} />
        {item.runs_on_smhub !== undefined && <p class="muted small">{t(item.runs_on_smhub ? 'market.on_smhub' : 'market.not_on_smhub')}</p>}
      </Card>
      {item.versions.length > 0 && (
        <Card title={t('market.versions')}>
          <div class="list">
            {item.versions.map((v) => (
              <div class="row" key={v.version}>
                <span class="row-text">
                  <span class="row-title">{v.version}</span>
                  <span class="row-sub">
                    {[v.withdrawn ? (v.withdrawn.reason ? t('market.version_withdrawn_reason', { reason: v.withdrawn.reason }) : t('market.version_withdrawn')) : null, v.fits ? null : t('market.version_needs', { range: v.homesm }), bytes(v.size)]
                      .filter(Boolean)
                      .join(' · ')}
                  </span>
                </span>
                <span class="row-end">
                  {v.version === i?.version ? (
                    <Pill tone="ok">{t('market.installed')}</Pill>
                  ) : canInstall(item, v) ? (
                    <Button size="sm" variant="quiet" onClick={() => setAsking(v.version)}>
                      {t('market.install')}
                    </Button>
                  ) : null}
                </span>
              </div>
            ))}
          </div>
        </Card>
      )}
      {using && <UsePage item={item.id} onClose={() => setUsing(false)} onAdded={(id) => goTo(`/page/${id}`)} />}
      {asking && <InstallDialog item={item} version={asking} market={market} onClose={() => setAsking(null)} onStale={onReload} onDone={done} />}
      {found && <InstallDialog item={found.item} version={found.link.preview.version} market={market} link={found.link} onClose={() => setFound(null)} onStale={onReload} onDone={done} />}
    </div>
  );
}

/** An item's page: /settings/marketplace/<publisher>/<name>. */
export function MarketItemPage({ params }: { params: { publisher: string; name: string } }) {
  const { market, setMarket, error, load } = useMarket();
  const id = `${params.publisher}.${params.name}`;
  const item = market?.items.find((i) => i.id === id);
  const replace = (next: Item) => market && setMarket({ ...market, items: market.items.map((i) => (i.id === next.id ? next : i)) });
  return (
    <div class="page">
      {/* The page's own title: the item's name, an author's text, comes after its label, below. */}
      <PageHead title={t('settings.marketplace')} back={PATH} />
      {!market && !error && <Spinner label={t('common.loading')} />}
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
      {market && !item && (
        <Empty icon="cart" title={t('market.gone_title')} action={<Link href={PATH}>{t('market.back_to_list')}</Link>}>
          {t('market.gone_text')}
        </Empty>
      )}
      {market && item && <ItemView item={item} market={market} onChanged={replace} onReload={() => void load()} />}
    </div>
  );
}
