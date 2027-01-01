// The Homes page of a person with Multihome on: a card for each home they
// look after, this one first, then the other homes of this installation,
// then the linked ones, with its devices and how many do not answer, its
// networks, what needs attention and when it was last active. Tapping a
// card opens that home as it always looks, through this core. A linked home
// is added with its address and a one-time code made there. Also the list
// the home switcher in the header opens. Loaded when first shown.
import { useEffect, useState } from 'preact/hooks';
import { api, ApiError, away, openHome } from '../api/client';
import type { HomeCard, HomeSummary } from '../api/types';
import { confirm, Dialog } from '../kit/dialog';
import { Icon, type IconName } from '../kit/icons';
import { Button, Empty, IconButton, PageHead, Pill, Spinner, TextField, cx, type Tone } from '../kit/kit';
import { errorText } from '../state/errors';
import { session } from '../state/system';
import { toast } from '../state/toasts';
import { multihome } from '../shell/HomeBar';
import { dateTime, relative } from '../text/format';
import { t } from '../text/t';
import '../styles/homes.css';

/** The person's homes, read once for the page and the switcher. */
async function readHomes(): Promise<HomeCard[]> {
  return (await api.homes()).homes;
}

const STATE_TONE: Record<HomeCard['state'], Tone> = { online: 'ok', unreachable: 'warn', withdrawn: 'danger' };

function stateText(h: HomeCard): string {
  if (h.here) return t('homes.this_home');
  // A home of this installation is always there: what is in it.
  if (h.local) return t('homes.devices', { count: h.summary?.devices ?? 0 });
  return t(`homes.state.${h.state}` as 'homes.state.online');
}

type Network = HomeSummary['networks'][number];

function networkLine(n: Network): string {
  const kind = t(`net.kind.${n.type}` as 'net.kind.zigbee');
  const state = t(`net.state.${n.state}` as 'net.state.running');
  if (n.type === 'bluetooth') return t('homes.net_listeners', { kind, state, count: n.radios ?? 0 });
  return n.devices !== undefined ? t('homes.net_devices', { kind, state, count: n.devices }) : t('homes.net_state', { kind, state });
}

type Attention = HomeSummary['attention'][number];
const ATTENTION_ICON: Record<Attention['kind'], IconName> = { alarm: 'siren', module_failing: 'warn', left_network: 'signal', battery_low: 'battery' };

function attentionText(a: Attention): string {
  if (a.kind === 'alarm') return t(`homes.alarm.${a.capability ?? 'alarm_panel'}` as 'homes.alarm.alarm_panel', { name: a.name });
  return t(`homes.attention.${a.kind}` as 'homes.attention.battery_low', { name: a.name });
}

function Summary({ s }: { s: HomeSummary }) {
  return (
    <>
      <p class="home-card-line">
        {t('homes.devices', { count: s.devices })}
        {s.not_answering > 0 ? (
          <span class="home-card-warn"> · {t('homes.not_answering', { count: s.not_answering })}</span>
        ) : (
          s.devices > 0 && <span class="muted"> · {t('homes.all_answer', { count: s.devices })}</span>
        )}
      </p>
      {s.networks.length === 0 ? (
        <p class="home-card-line muted small">{t('homes.no_networks')}</p>
      ) : (
        <ul class="home-card-nets">
          {s.networks.map((n) => (
            <li key={`${n.module}/${n.id}`} class={cx(n.state !== 'running' && 'is-warn')}>
              <Icon name={n.type === 'bluetooth' ? 'signal' : 'layers'} size={14} />
              {networkLine(n)}
            </li>
          ))}
        </ul>
      )}
      {s.attention.length === 0 ? (
        <p class="home-card-line home-card-ok small">
          <Icon name="check" size={14} />
          {t('homes.nothing_wrong')}
        </p>
      ) : (
        <ul class="home-card-attention">
          {s.attention.slice(0, 4).map((a, i) => (
            <li key={i} class={cx(a.kind === 'alarm' && 'is-alarm')}>
              <Icon name={ATTENTION_ICON[a.kind]} size={14} />
              {attentionText(a)}
            </li>
          ))}
          {s.attention.length + (s.more ?? 0) > 4 && <li class="muted">{t('homes.more', { count: s.attention.length + (s.more ?? 0) - 4 })}</li>}
        </ul>
      )}
    </>
  );
}

/** Opens a home in this tab: the one shown, another of this installation, or a linked one. */
function open(h: HomeCard) {
  if (h.here) {
    // The home of this page's own list: this tab's, unless a linked home is shown.
    if (away) openHome(null, '/');
    else location.assign('/');
  } else if (h.local) {
    const home = h.home ?? h.id;
    if (home === session.value?.home) openHome(null, '/');
    else openHome({ id: home, name: h.name });
  } else openHome({ id: h.id, name: h.name });
}

/** A linked home's details: its address and the link, and removing the link (only the link). */
function Details({ h, onClose, reload }: { h: HomeCard; onClose: () => void; reload: () => void }) {
  const remove = async () => {
    const ok = await confirm({ title: t('homes.withdraw_title', { name: h.name }), text: t('homes.withdraw_text', { name: h.name }), yes: t('homes.withdraw'), danger: true });
    if (!ok) return;
    try {
      await api.removeHome(h.id);
      onClose();
      if (away?.id === h.id) openHome(null);
      else reload();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={h.name || t('homes.unnamed')}
      size="sm"
      footer={
        <>
          <Button variant="danger" icon="trash" onClick={() => void remove()}>
            {t('homes.withdraw')}
          </Button>
          <Button variant="primary" onClick={() => open(h)}>
            {t('homes.open')}
          </Button>
        </>
      }
    >
      <dl class="home-details">
        <dt>{t('homes.address')}</dt>
        <dd>{h.address}</dd>
        {h.added && (
          <>
            <dt>{t('homes.linked_on')}</dt>
            <dd>{dateTime(h.added)}</dd>
          </>
        )}
        {h.last_reached && (
          <>
            <dt>{t('homes.last_reached')}</dt>
            <dd>{dateTime(h.last_reached)}</dd>
          </>
        )}
      </dl>
      <p class="muted small">{t('homes.link_rights')}</p>
    </Dialog>
  );
}

function HomeTile({ h, reload }: { h: HomeCard; reload: () => void }) {
  const current = away ? away.id === h.id : h.here;
  const [details, setDetails] = useState(false);
  const online = h.state === 'online';
  const when = online ? h.summary?.last_active : h.last_reached;
  return (
    <article class={cx('card', 'home-card', current && 'is-current', !online && 'is-away')}>
      <button type="button" class="home-card-main" onClick={() => open(h)} aria-current={current ? 'page' : undefined}>
        <span class="home-card-head">
          <span class="row-icon">
            <Icon name="home" size={18} />
          </span>
          <span class="home-card-titles">
            <span class="home-card-name">{h.name || t('homes.unnamed')}</span>
            {h.here && <span class="muted small">{t('homes.this_home')}</span>}
          </span>
          {!h.local && <Pill tone={STATE_TONE[h.state]}>{t(`homes.state.${h.state}` as 'homes.state.online')}</Pill>}
        </span>
        {h.summary ? <Summary s={h.summary} /> : <p class="home-card-line muted">{h.state === 'withdrawn' ? t('homes.withdrawn_text') : t('homes.unreachable_text')}</p>}
        <p class="home-card-when muted small">
          {when ? (online ? t('homes.active', { when: relative(when) }) : t('homes.reached', { when: relative(when) })) : online ? t('homes.quiet') : t('homes.never_reached')}
        </p>
      </button>
      {!h.here && !h.local && (
        <div class="home-card-foot">
          <IconButton icon="more" size="sm" label={t('homes.details')} onClick={() => setDetails(true)} />
        </div>
      )}
      {details && <Details h={h} onClose={() => setDetails(false)} reload={reload} />}
    </article>
  );
}

function AddHome({ onClose, onAdded }: { onClose: () => void; onAdded: () => void }) {
  const [address, setAddress] = useState('');
  const [code, setCode] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      const h = await api.addHome(address.trim(), code.trim());
      toast({ tone: 'ok', text: t('homes.added', { name: h.name }) });
      onAdded();
      onClose();
    } catch (e) {
      // Refused from away, and to a person whose rights hold only at some hours.
      setError(e instanceof ApiError && e.code === 'forbidden' ? t('homes.add_refused') : errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('homes.add_title')}
      description={t('homes.add_text')}
      onSubmit={() => void submit()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!address.trim() || !code.trim()}>
            {t('homes.add')}
          </Button>
        </>
      }
    >
      <TextField label={t('homes.address')} hint={t('homes.address_hint')} value={address} onValue={setAddress} placeholder="http://192.168.1.20:8080" autoFocus inputMode="url" />
      <TextField label={t('homes.code')} hint={t('homes.code_hint')} value={code} onValue={setCode} placeholder="7kq2-m9xd-4hvb" autoComplete="off" />
      {error && <p class="field-error">{error}</p>}
    </Dialog>
  );
}

export function HomesPage() {
  const [list, setList] = useState<HomeCard[] | null>(null);
  const [limit, setLimit] = useState(20);
  const [error, setError] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const load = async () => {
    try {
      const r = await api.homes();
      setList(r.homes);
      setLimit(r.limit);
      setError(null);
    } catch (e) {
      setError(errorText(e));
    }
  };
  useEffect(() => {
    void load();
    // Read again when the page is shown again (a tab brought back).
    const back = () => document.visibilityState === 'visible' && void load();
    document.addEventListener('visibilitychange', back);
    return () => document.removeEventListener('visibilitychange', back);
  }, []);
  const full = (list ?? []).filter((h) => !h.local).length >= limit;
  return (
    <div class="page">
      <PageHead
        title={t('homes.title')}
        sub={t('homes.sub')}
        actions={
          <>
            <IconButton icon="refresh" label={t('common.reload')} onClick={() => void load()} />
            <Button variant="primary" icon="plus" onClick={() => setAdding(true)} disabled={!list || full}>
              {t('homes.add')}
            </Button>
          </>
        }
      />
      {error && <p class="field-error">{error}</p>}
      {!list && !error && <Spinner label={t('common.loading')} />}
      {list && (
        <div class="homes-grid">
          {list.map((h) => (
            <HomeTile h={h} key={h.id} reload={() => void load()} />
          ))}
        </div>
      )}
      {list && list.every((h) => h.local) && (
        <Empty icon="link" title={list.length > 1 ? t('homes.all_here_title') : t('homes.none_title')} action={<Button onClick={() => setAdding(true)}>{t('homes.add')}</Button>}>
          {list.length > 1 ? t('homes.all_here_text') : t('homes.none_text')}
        </Empty>
      )}
      {adding && <AddHome onClose={() => setAdding(false)} onAdded={() => void load()} />}
    </div>
  );
}

/** The home switcher's list: which home this page shows, and the others to switch to. */
export function HomesMenu({ onClose }: { onClose: () => void }) {
  const [list, setList] = useState<HomeCard[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    readHomes().then(setList, (e) => setError(errorText(e)));
  }, []);
  return (
    <Dialog open onClose={onClose} title={t('homes.switch')} size="sm">
      {error && <p class="field-error">{error}</p>}
      {!list && !error && <Spinner label={t('common.loading')} />}
      {list && (
        <div class="homes-menu">
          {list.map((h) => {
            const current = away ? away.id === h.id : h.here;
            return (
              <button type="button" class="homes-menu-item" aria-pressed={current} key={h.id} onClick={() => (current ? onClose() : open(h))}>
                <span class="homes-menu-name">{h.name || t('homes.unnamed')}</span>
                <span class="homes-menu-sub">{h.here ? t('homes.this_home') : stateText(h)}</span>
                {current && <Icon name="check" size={16} />}
              </button>
            );
          })}
        </div>
      )}
      {multihome() && (
        <div class="form-actions">
          <Button
            icon="grid"
            onClick={() => {
              onClose();
              if (away) openHome(null);
              else location.assign('/homes');
            }}
          >
            {t('homes.all')}
          </Button>
        </div>
      )}
    </Dialog>
  );
}
