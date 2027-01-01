// Settings › Remote Link, for an administrator of the installation: the
// home's link to Remote Link (docs/contracts/api.md, "Remote Link"). One state at a time, each with a
// headline, a sentence and what the person can do: not linked ("Connect this
// home"), linking (the link, its QR code and when it ends), connecting,
// getting the certificate, on (the address and its QR code), a payment that
// failed, ended, turned off, not connected with the reason. What the relays
// told the home, and that its licence could not be renewed for two days, is
// a notice at the top while the link is on. "Details" holds what a technical
// person looks for, and "Remove this home from the account".
//
// The state is the topic `remote_link` of the event connection, the whole of it
// each time. The page asks for it once when it opens and when its tab is
// shown again, which is also what makes the core ask the account service
// (at most once a minute): nothing is asked on a timer. QR codes are drawn
// by the core (`POST /qr`). Loaded when the section is first opened.
import { signal } from '@preact/signals';
import type { ComponentChildren } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { ApiError, request } from '../../api/client';
import { qrOf } from '../../api/qr';
import type { components } from '../../api/schema';
import { copyAndSay } from '../../kit/copy';
import { confirm } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Button, Card, Meter, Pill, Spinner, SwitchRow, type Tone } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { session } from '../../state/system';
import { onTopic, useTopics } from '../../state/live';
import { toast } from '../../state/toasts';
import { bytes, date, dateTime, duration, when } from '../../text/format';
import { t, tx } from '../../text/t';
import './remote-link.css';

type RemoteLinkState = components['schemas']['RemoteLinkState'];
type Relay = components['schemas']['RemoteLinkRelay'];
type Doing = 'connect' | 'cancel' | 'on' | 'off' | 'leave' | 'post_quantum' | 'paired_apps';

/** Remote Link as the core last said it. */
export const remoteLink = signal<RemoteLinkState | null>(null);

/** Counts what the event connection said. Once the topic is heard it carries
 * every change, so an answer to a request that left the core before the
 * latest of them never replaces it. */
let heard = 0;

onTopic('remote_link', (m) => {
  if (!m.data || typeof m.data !== 'object') return;
  heard++;
  remoteLink.value = m.data as RemoteLinkState;
});

/** A request whose answer is the state. */
async function ask(method: string, path: string, body?: unknown): Promise<void> {
  const before = heard;
  const state = await request<RemoteLinkState>(method, path, body);
  if (heard === before) remoteLink.value = state;
}

/** An address a browser opens, or nothing: only http and https are ever made a link. */
const web = (address: string | undefined): string | undefined => (address && /^https?:\/\//i.test(address) ? address : undefined);

/** The home's address as people say it: without the scheme. */
const bare = (address: string) => address.replace(/^https:\/\//i, '').replace(/\/$/, '');

/** Whether this page is itself open at the home's public address. */
function openedAt(address: string | undefined): boolean {
  try {
    return !!address && new URL(address).origin === location.origin;
  } catch {
    return false;
  }
}

/** How a failed change is said: the account service that cannot be reached in the page's own words. */
function say(e: unknown): string {
  if (e instanceof ApiError && e.code === 'service_unavailable') return e.retryAfter ? t('remote_link.error_busy', { time: duration(e.retryAfter) }) : t('remote_link.error_service');
  return errorText(e);
}

function Notice({ tone, children }: { tone: 'warn' | 'info'; children: ComponentChildren }) {
  return (
    <div class={`notice tone-${tone}`} role="status">
      <Icon name={tone === 'warn' ? 'warn' : 'info'} />
      <div class="notice-body">{children}</div>
    </div>
  );
}

/** A link to the account pages or to the home's address, as a button: it opens in a tab of its own. */
function Out({ href, primary, children }: { href: string; primary?: boolean; children: ComponentChildren }) {
  return (
    <a class={`btn ${primary ? 'btn-primary' : 'btn-secondary'}`} href={href} target="_blank" rel="noopener noreferrer">
      <span class="btn-label">{children}</span>
    </a>
  );
}

/** A QR code drawn by the core, shown as a picture beside what it is for. */
function Qr({ text, caption }: { text: string; caption: string }) {
  const [url, setUrl] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let live = true;
    let made: string | undefined;
    setUrl(null);
    setFailed(false);
    qrOf(text).then(
      (u) => {
        if (live) setUrl((made = u));
        else URL.revokeObjectURL(u);
      },
      () => live && setFailed(true),
    );
    return () => {
      live = false;
      if (made) URL.revokeObjectURL(made);
    };
  }, [text]);
  return (
    <figure class="remote-link-qr">
      <div class="remote-link-qr-code">{url ? <img src={url} alt={t('remote_link.qr_of', { address: bare(text) })} /> : failed ? <Icon name="warn" /> : <Spinner />}</div>
      <figcaption>{caption}</figcaption>
    </figure>
  );
}

/** An address as text, a link where a browser opens it, with Copy. */
function Address({ address, short }: { address: string; short?: boolean }) {
  const href = web(address);
  // After a copy the browser did not allow, the whole address, to copy by hand.
  const [whole, setWhole] = useState(false);
  const shown = short && !whole ? bare(address) : address;
  return (
    <div class="remote-link-address">
      {href ? (
        <a href={href} target="_blank" rel="noopener noreferrer">
          {shown}
        </a>
      ) : (
        <span>{shown}</span>
      )}
      <Button size="sm" icon="copy" onClick={() => void copyAndSay(address).then((copied) => copied || setWhole(true))}>
        {t('common.copy')}
      </Button>
    </div>
  );
}

const RELAY_TONE: Record<Relay['state'], Tone> = { connecting: 'info', connected: 'ok', waiting: 'warn', refused: 'danger', leaving: 'info' };

/** What a technical person looks for, and leaving the account. */
function Details({ s, open, onToggle, leaving, onLeave }: { s: RemoteLinkState; open: boolean; onToggle: (open: boolean) => void; leaving: boolean; onLeave: () => void }) {
  const c = s.certificate;
  const d = s.data;
  return (
    <details class="remote-link-details" open={open} onToggle={(e) => onToggle((e.currentTarget as HTMLDetailsElement).open)}>
      <summary>{t('common.details')}</summary>
      <dl class="kv">
        {!!s.relays?.length && (
          <>
            <dt>{t('remote_link.relays')}</dt>
            <dd>
              <ul class="remote-link-relays">
                {s.relays.map((r) => (
                  <li key={r.id}>
                    <span class="mono">{r.host}</span>
                    <Pill tone={RELAY_TONE[r.state] ?? 'neutral'}>{t(`remote_link.relay.${r.state}`)}</Pill>
                    {r.state === 'connected' && r.since ? <span class="muted">{t('remote_link.since', { when: when(r.since) })}</span> : r.reason ? <span class="muted">{tx(`remote_link.relay_reason.${r.reason}`, r.reason)}</span> : null}
                  </li>
                ))}
              </ul>
            </dd>
          </>
        )}
        {c && (
          <>
            <dt>{t('remote_link.certificate')}</dt>
            <dd>
              {c.expires ? [t('remote_link.valid_until', { when: date(c.expires) }), c.renews && t('remote_link.renews_on', { when: date(c.renews) })].filter(Boolean).join(' · ') : t('remote_link.certificate_none')}
              {c.error && <div class="muted">{t('remote_link.certificate_error', { error: c.error })}</div>}
            </dd>
          </>
        )}
        {s.token_expires && (
          <>
            <dt>{t('remote_link.token')}</dt>
            <dd>{`${t('remote_link.valid_until', { when: dateTime(s.token_expires) })} · ${t('remote_link.token_daily')}`}</dd>
          </>
        )}
        {s.hub_key && (
          <>
            <dt>{t('remote_link.hub_key')}</dt>
            <dd class="mono">{s.hub_key}</dd>
          </>
        )}
        {d && (
          <>
            <dt>{t('remote_link.data')}</dt>
            <dd class="remote-link-data">
              {d.limit_bytes ? t('remote_link.of', { used: bytes(d.used_bytes), limit: bytes(d.limit_bytes) }) : bytes(d.used_bytes)}
              {!!d.limit_bytes && <Meter value={d.used_bytes} max={d.limit_bytes} label={t('remote_link.data')} tone={d.used_bytes >= d.limit_bytes ? 'danger' : d.used_bytes >= 0.8 * d.limit_bytes ? 'warn' : undefined} />}
            </dd>
          </>
        )}
        {s.service_unreachable_since && (
          <>
            <dt>{t('remote_link.service')}</dt>
            <dd>{t('remote_link.service_silent', { when: when(s.service_unreachable_since) })}</dd>
          </>
        )}
      </dl>
      <div>
        <Button icon="trash" busy={leaving} onClick={onLeave}>
          {t('remote_link.leave')}
        </Button>
      </div>
    </details>
  );
}

export function RemoteLinkSection() {
  useTopics('remote_link');
  const s = remoteLink.value;
  const [failed, setFailed] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<Doing | null>(null);
  const [details, setDetails] = useState(false);

  const read = () =>
    ask('GET', '/remote-link').then(
      () => setFailed(null),
      (e: unknown) => setFailed(say(e)),
    );
  // Opening the page is reading the state, and so is coming back to its tab
  // (from paying at the account pages): the core then asks the account
  // service again. Every other change arrives over the event connection.
  useEffect(() => {
    void read();
    const shown = () => {
      if (!document.hidden) void read();
    };
    document.addEventListener('visibilitychange', shown);
    return () => document.removeEventListener('visibilitychange', shown);
  }, []);
  // What a failed change said is about the state it was tried in.
  useEffect(() => setError(null), [s?.state]);

  if (!s) {
    return (
      <Card title={t('settings.remote_link')}>
        {failed ? (
          <>
            <p class="field-error" role="alert">
              {failed}
            </p>
            <div>
              <Button icon="refresh" onClick={() => void read()}>
                {t('common.try_again')}
              </Button>
            </div>
          </>
        ) : (
          <Spinner label={t('common.loading')} />
        )}
      </Card>
    );
  }

  const run = async (what: Doing, call: () => Promise<void>) => {
    setBusy(what);
    setError(null);
    try {
      await call();
    } catch (e) {
      // The state moved on under the button (another administrator, the link itself): show it.
      if (e instanceof ApiError && e.code === 'conflict') void read();
      else setError(say(e));
    } finally {
      setBusy(null);
    }
  };
  const connect = () => void run('connect', () => ask('POST', '/remote-link/link'));
  const cancel = () => void run('cancel', () => ask('DELETE', '/remote-link/link'));
  const here = openedAt(s.address);
  const turn = async (on: boolean) => {
    // Turned off from away, it cannot be turned on again from there.
    if (!on && here && !(await confirm({ title: t('remote_link.turn_off_title'), text: t('remote_link.turn_off_here'), yes: t('remote_link.turn_off'), danger: true }))) return;
    await run(on ? 'on' : 'off', () => ask('PATCH', '/remote-link', { on }));
  };
  // From outside, post-quantum connections only: the core keeps it, linked or not.
  const postQuantumOnly = async (only: boolean) => {
    // Turned on over a connection without post-quantum protection, it signs this browser out.
    if (only && session.value?.post_quantum === false && !(await confirm({ title: t('remote_link.post_quantum_only'), text: t('remote_link.post_quantum_only_here'), yes: t('remote_link.turn_on'), danger: true }))) return;
    await run('post_quantum', () => ask('PATCH', '/remote-link', { post_quantum_only: only }));
  };
  // From outside, paired apps only: a browser from outside gets one plain page.
  const pairedAppsOnly = (only: boolean) => run('paired_apps', () => ask('PATCH', '/remote-link', { paired_apps_only: only }));
  const leave = async () => {
    const text = here ? `${t('remote_link.leave_text')} ${t('remote_link.leave_here')}` : t('remote_link.leave_text');
    if (!(await confirm({ title: t('remote_link.leave_title'), text, yes: t('remote_link.leave_yes'), danger: true }))) return;
    await run('leave', async () => {
      await ask('POST', '/remote-link/leave');
      toast({ tone: 'ok', text: t('remote_link.left') });
    });
  };

  const account = web(s.account);
  const off = (
    <Button busy={busy === 'off'} onClick={() => void turn(false)}>
      {t('remote_link.turn_off')}
    </Button>
  );
  const manage = account && <Out href={account}>{t('remote_link.manage')}</Out>;
  const notices = (s.notices ?? []).map((n) => (
    <Notice key={n} tone={n === 'fair_use_near' ? 'info' : 'warn'}>
      {t(`remote_link.notice.${n}`)}
    </Notice>
  ));
  // The address with its QR code, while it answers.
  const reach = s.address && (
    <>
      <Address address={s.address} short />
      {web(s.address) && <Qr text={s.address} caption={t('remote_link.scan_address')} />}
    </>
  );
  const soon = s.address && <p class="muted">{t('remote_link.address_soon', { address: bare(s.address) })}</p>;

  let title: string;
  let body: ComponentChildren;
  let actions: ComponentChildren;
  switch (s.state) {
    case 'linking': {
      const link = s.link;
      const href = web(link?.url);
      title = t('remote_link.linking_title');
      body = (
        <>
          <p>{t('remote_link.linking_text')}</p>
          {link && (
            <>
              <Address address={link.url} />
              <Qr text={link.url} caption={t('remote_link.scan_link')} />
              <p>
                {t('remote_link.link_code')} <strong class="remote-link-code">{link.code}</strong>
              </p>
              <p class="muted">{t('remote_link.link_ends', { when: when(link.ends) })}</p>
            </>
          )}
        </>
      );
      actions = (
        <>
          {href && (
            <Out href={href} primary>
              {t('remote_link.open_link')}
            </Out>
          )}
          <Button busy={busy === 'cancel'} onClick={cancel}>
            {t('common.cancel')}
          </Button>
        </>
      );
      break;
    }
    case 'connecting':
      title = t('remote_link.connecting_title');
      body = (
        <>
          {notices}
          <p class="remote-link-working">
            <Spinner />
            <span>{t('remote_link.connecting_text')}</span>
          </p>
          {soon}
        </>
      );
      actions = off;
      break;
    case 'certificate':
      title = t('remote_link.certificate_title');
      body = (
        <>
          {notices}
          <p class="remote-link-working">
            <Spinner />
            <span>{t('remote_link.certificate_text')}</span>
          </p>
          {s.certificate?.error && <Notice tone="warn">{t('remote_link.certificate_failing')}</Notice>}
          {soon}
        </>
      );
      actions = off;
      break;
    case 'connected': {
      const l = s.licence;
      title = t('remote_link.on_title');
      body = (
        <>
          {notices}
          <p>{t('remote_link.on_text')}</p>
          {reach}
          {l?.paid_until && (l.state === 'active' || l.state === 'trial') && <p>{t(l.state === 'trial' ? 'remote_link.trial_until' : 'remote_link.paid_until', { when: date(l.paid_until, 'long') })}</p>}
          {account && <p class="muted small">{t('remote_link.manage_hint')}</p>}
        </>
      );
      actions = (
        <>
          {manage}
          {off}
        </>
      );
      break;
    }
    case 'grace': {
      const until = s.licence?.grace_until;
      title = t('remote_link.grace_title');
      body = (
        <>
          {notices}
          <p>{until ? t('remote_link.grace_text', { when: date(until, 'long') }) : t('remote_link.grace_text_open')}</p>
          {reach}
        </>
      );
      actions = (
        <>
          {account && (
            <Out href={account} primary>
              {t('remote_link.update_payment')}
            </Out>
          )}
          {off}
        </>
      );
      break;
    }
    case 'ended':
      title = t('remote_link.ended_title');
      body = <p>{t('remote_link.ended_text')}</p>;
      actions = account && (
        <Out href={account} primary>
          {t('remote_link.renew')}
        </Out>
      );
      break;
    case 'not_connected':
      title = t('remote_link.not_connected_title');
      body = (
        <>
          {notices}
          <p>{s.reason ? t(`remote_link.reason.${s.reason}`) : t('remote_link.not_connected_text')}</p>
          <p>{t('remote_link.at_home')}</p>
          {soon}
        </>
      );
      actions = off;
      break;
    default:
      if (s.reason === 'no_service_root') {
        // This build holds no key of the service root: nothing to offer.
        title = t('remote_link.off_title');
        body = <Notice tone="warn">{t('remote_link.reason.no_service_root')}</Notice>;
        actions = null;
      } else if (s.linked) {
        title = t('remote_link.turned_off_title');
        body = (
          <>
            <p>{t('remote_link.turned_off_text')}</p>
            {soon}
          </>
        );
        actions = (
          <>
            <Button variant="primary" busy={busy === 'on'} onClick={() => void turn(true)}>
              {t('remote_link.turn_on')}
            </Button>
            {manage}
          </>
        );
      } else {
        title = t('remote_link.off_title');
        body = (
          <>
            {s.reason && <Notice tone="warn">{t(`remote_link.reason.${s.reason}`)}</Notice>}
            <p>{t('remote_link.off_text')}</p>
            <p>{t('remote_link.off_paid')}</p>
            <p class="muted">{t('remote_link.off_how')}</p>
          </>
        );
        actions = (
          <Button variant="primary" icon="cloud" busy={busy === 'connect'} onClick={connect}>
            {t('remote_link.connect')}
          </Button>
        );
      }
  }

  return (
    <Card title={title}>
      {/* The state changes by itself: a screen reader hears the new headline. */}
      <span class="visually-hidden" role="status">
        {title}
      </span>
      {body}
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
      {actions && <div class="cluster">{actions}</div>}
      <SwitchRow
        label={t('remote_link.post_quantum_only')}
        hint={
          <>
            {t('remote_link.post_quantum_only_hint')} {t('remote_link.post_quantum_only_password')}
          </>
        }
        checked={!!s.post_quantum_only}
        disabled={busy === 'post_quantum'}
        onChange={(only) => void postQuantumOnly(only)}
      />
      <SwitchRow
        label={t('remote_link.paired_apps_only')}
        hint={t('remote_link.paired_apps_only_hint')}
        checked={!!s.paired_apps_only}
        disabled={busy === 'paired_apps'}
        onChange={(only) => void pairedAppsOnly(only)}
      />
      {s.linked && <Details s={s} open={details} onToggle={setDetails} leaving={busy === 'leave'} onLeave={() => void leave()} />}
    </Card>
  );
}
