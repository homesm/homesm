// Settings › People › (person) › Calendar on other devices
// (/people/{id}/calendar-apps, a chunk of its own; docs/contracts/api.md,
// "Calendars on other devices"): what works on which phone and program, said
// plainly; the person's app passwords, one a device (made only by the person
// for themselves, the secret shown once; listed and revoked by the person or
// an administrator); the iPhone's and Mac's profile; DAVx5's and
// Thunderbird's steps with the address (`GET /calendar/dav`) and its QR code
// (`POST /qr`); and, on the person's own page, the read-only feeds of the
// calendars they may make one for: their own, and for an administrator the
// home's kept in HomeSM (made, its address copied, made again, stopped).
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { apiUrl, request } from '../api/client';
import { qrOf } from '../api/qr';
import type { components } from '../api/schema';
import { copyText, sayCopyRefused } from '../kit/copy';
import { confirm, Dialog } from '../kit/dialog';
import { Button, Card, Empty, PageHead, Row, SelectField, Spinner, TextField } from '../kit/kit';
import { errorText } from '../state/errors';
import { isAdmin, loadPeople, people, session } from '../state/system';
import { toast } from '../state/toasts';
import { relative } from '../text/format';
import { t } from '../text/t';
import '../styles/pages.css';
import '../styles/people.css';
import './calendar-apps.css';

type S = components['schemas'];
type Password = S['CalendarPassword'];
type Made = Password & { secret: string };
type Feed = S['CalendarFeed'];
type Calendar = S['Calendar'];
type Dav = S['CalendarDav'];
type FeedLevel = 'full' | 'titles' | 'busy';

/** Limits of the API, as the contract writes them. */
const MAX_PASSWORDS = 10;
const MAX_DEVICE = 40;

const enc = encodeURIComponent;
const passwords = {
  list: (p: string) => request<Password[]>('GET', `/people/${enc(p)}/calendar-passwords`),
  make: (p: string, device: string) => request<Made>('POST', `/people/${enc(p)}/calendar-passwords`, { device }),
  revoke: (p: string, pw: string) => request<void>('DELETE', `/people/${enc(p)}/calendar-passwords/${enc(pw)}`),
  profile: (p: string, pw: string) => apiUrl(`/people/${enc(p)}/calendar-passwords/${enc(pw)}/profile.mobileconfig`),
};
const feeds = {
  get: (c: string) => request<Feed>('GET', `/calendars/${enc(c)}/feed`),
  make: (c: string, level: FeedLevel) => request<Feed & { url: string }>('POST', `/calendars/${enc(c)}/feed`, { level }),
  stop: (c: string) => request<void>('DELETE', `/calendars/${enc(c)}/feed`),
};

/** Copies a text and says so; where the browser does not allow it, the text stays on the screen to copy by hand. */
async function copy(text: string, said: string) {
  if (await copyText(text)) toast({ tone: 'ok', text: said });
  else sayCopyRefused();
}

/** A text to copy, with its button: a password, an address. */
function CopyField({ label, value, said, mono }: { label: string; value: string; said: string; mono?: boolean }) {
  return (
    <div class="calapps-copy">
      <TextField label={label} value={value} onValue={() => undefined} readOnly class={mono ? 'calapps-mono' : undefined} />
      <Button size="sm" icon="copy" onClick={() => void copy(value, said)}>
        {t('calapps.copy')}
      </Button>
    </div>
  );
}

/** What works on which phone and program, said plainly. */
function WhatWorks({ dav }: { dav: Dav | null }) {
  const rows: [string, string][] = [
    [t('calapps.works_iphone'), t('calapps.works_iphone_text')],
    [t('calapps.works_android'), t('calapps.works_android_text')],
    [t('calapps.works_computer'), t('calapps.works_computer_text')],
    [t('calapps.works_web'), t('calapps.works_web_text')],
  ];
  return (
    <Card title={t('calapps.what_works')}>
      <p class="muted small">{t('calapps.intro')}</p>
      <dl class="calapps-works">
        {rows.map(([k, v]) => (
          <div key={k}>
            <dt>{k}</dt>
            <dd>{v}</dd>
          </div>
        ))}
      </dl>
      <p class="small">{t('calapps.not_again')}</p>
      {dav && <p class="small">{dav.remote ? t('calapps.address_remote') : t('calapps.address_home')}</p>}
      <p class="small">
        {t('calapps.reminders')} <Link href="/settings/calendar">{t('calapps.reminders_where')}</Link>
      </p>
    </Card>
  );
}

/** The secret of a new password, shown once, with what to do with it on each kind of device. */
function MadeDialog({ made, person, dav, onClose }: { made: Made; person: string; dav: Dav | null; onClose: () => void }) {
  return (
    <Dialog open title={t('calapps.made_title', { device: made.device })} description={t('calapps.made_once')} onClose={onClose} footer={<Button variant="primary" onClick={onClose}>{t('common.done')}</Button>}>
      <div class="stack-sm">
        <CopyField label={t('calapps.login')} value={made.login} said={t('calapps.copied_login')} mono />
        <CopyField label={t('calapps.password')} value={made.secret} said={t('calapps.copied_password')} mono />
        {dav && <CopyField label={t('calapps.address')} value={dav.url} said={t('calapps.copied_address')} mono />}
        <p class="small muted">{t('calapps.made_next')}</p>
        <div class="cluster">
          <a class="btn btn-secondary btn-sm" href={passwords.profile(person, made.id)} download={`${made.login}.mobileconfig`}>
            {t('calapps.profile')}
          </a>
        </div>
      </div>
    </Dialog>
  );
}

/** The person's app passwords: made by the person alone, listed and revoked by them or an administrator. */
function Passwords({ person, own, signIn, dav, onList }: { person: string; own: boolean; signIn: boolean; dav: Dav | null; onList: (l: Password[]) => void }) {
  const [list, setList] = useState<Password[] | null>(null);
  const [device, setDevice] = useState('');
  const [busy, setBusy] = useState(false);
  const [made, setMade] = useState<Made | null>(null);
  const read = () =>
    passwords.list(person).then(
      (l) => (setList(l), onList(l)),
      () => setList([]),
    );
  useEffect(() => void read(), [person]);
  const name = people.value?.find((x) => x.id === person)?.name ?? t('cause.someone');
  const make = async () => {
    setBusy(true);
    try {
      const m = await passwords.make(person, device.trim());
      setMade(m);
      setDevice('');
      void read();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const revoke = async (p: Password) => {
    if (!(await confirm({ title: t('calapps.revoke_title', { device: p.device }), text: t('calapps.revoke_text'), yes: t('calapps.revoke'), danger: true }))) return;
    try {
      await passwords.revoke(person, p.id);
      toast({ tone: 'ok', text: t('calapps.revoked', { device: p.device }) });
      void read();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  if (!signIn)
    return (
      <Card title={t('calapps.passwords')}>
        <p class="muted">{t('calapps.no_sign_in', { name })}</p>
      </Card>
    );
  const full = (list?.length ?? 0) >= MAX_PASSWORDS;
  return (
    <Card title={t('calapps.passwords')}>
      <p class="muted small">{own ? t('calapps.passwords_text') : t('calapps.passwords_other', { name })}</p>
      {!list ? (
        <Spinner />
      ) : list.length ? (
        <div class="list">
          {list.map((p) => (
            <Row
              key={p.id}
              icon="key"
              title={p.device}
              sub={[p.login, t('calapps.made_at', { when: relative(p.made) }), p.used ? t('calapps.used_at', { when: relative(p.used) }) : t('calapps.never_used')].join(' · ')}
              end={
                <span class="cluster">
                  <a class="btn btn-ghost btn-sm" href={passwords.profile(person, p.id)} download={`${p.login}.mobileconfig`} title={t('calapps.profile_hint')}>
                    {t('calapps.profile_short')}
                  </a>
                  <Button size="sm" variant="quiet" icon="trash" onClick={() => void revoke(p)}>
                    {t('calapps.revoke')}
                  </Button>
                </span>
              }
            />
          ))}
        </div>
      ) : (
        <p class="small">{t('calapps.none')}</p>
      )}
      {own && !full && (
        <form
          class="calapps-new"
          onSubmit={(e) => {
            e.preventDefault();
            if (device.trim()) void make();
          }}
        >
          <TextField label={t('calapps.device')} hint={t('calapps.device_hint')} value={device} onValue={setDevice} maxLength={MAX_DEVICE} />
          <Button type="submit" variant="primary" icon="key" busy={busy} disabled={!device.trim()}>
            {t('calapps.make')}
          </Button>
        </form>
      )}
      {own && full && <p class="small muted">{t('calapps.full', { count: MAX_PASSWORDS })}</p>}
      {made && <MadeDialog made={made} person={person} dav={dav} onClose={() => setMade(null)} />}
    </Card>
  );
}

/** The steps on each kind of device, with the address and its QR code. */
function Steps({ dav, login }: { dav: Dav | null; login?: string }) {
  const [qr, setQr] = useState<string | null>(null);
  useEffect(() => {
    if (!dav) return;
    let url: string | null = null;
    qrOf(dav.url).then(
      (u) => setQr((url = u)),
      () => setQr(null),
    );
    return () => void (url && URL.revokeObjectURL(url));
  }, [dav?.url]);
  const user = login ?? t('calapps.your_login');
  return (
    <>
      <Card title={t('calapps.iphone_title')}>
        <ol class="calapps-steps">
          <li>{t('calapps.iphone_1')}</li>
          <li>{t('calapps.iphone_2')}</li>
          <li>{t('calapps.iphone_3')}</li>
          <li>{t('calapps.iphone_4')}</li>
        </ol>
      </Card>
      <Card title={t('calapps.android_title')}>
        <div class="calapps-android">
          <ol class="calapps-steps">
            <li>{t('calapps.android_1')}</li>
            <li>{t('calapps.android_2')}</li>
            <li>{t('calapps.android_3', { user })}</li>
            <li>{t('calapps.android_4')}</li>
            <li>{t('calapps.android_5')}</li>
          </ol>
          {dav && (
            <figure class="calapps-qr">
              {qr ? <img src={qr} alt={t('calapps.qr_alt', { address: dav.url })} width={160} height={160} /> : <Spinner />}
              <figcaption class="small muted">{t('calapps.qr_text')}</figcaption>
            </figure>
          )}
        </div>
        {dav && <CopyField label={t('calapps.address')} value={dav.url} said={t('calapps.copied_address')} mono />}
      </Card>
      <Card title={t('calapps.computer_title')}>
        <p class="small">{t('calapps.computer_text', { user })}</p>
      </Card>
    </>
  );
}

/** One calendar's feed: off, or on at a level; made, its address shown once, made again or stopped. */
function FeedRow({ c }: { c: Calendar }) {
  const [feed, setFeed] = useState<Feed | null>(null);
  const [level, setLevel] = useState<FeedLevel>('titles');
  const [busy, setBusy] = useState(false);
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => void feeds.get(c.id).then(setFeed, () => setFeed({ on: false })), [c.id]);
  const make = async (again: boolean) => {
    if (again && !(await confirm({ title: t('calapps.feed_again_title'), text: t('calapps.feed_again_text'), yes: t('calapps.feed_again') }))) return;
    setBusy(true);
    try {
      const f = await feeds.make(c.id, feed?.on && feed.level ? (feed.level as FeedLevel) : level);
      setFeed(f);
      setUrl(f.url);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const stop = async () => {
    if (!(await confirm({ title: t('calapps.feed_stop_title', { name: c.name }), text: t('calapps.feed_stop_text'), yes: t('calapps.feed_stop'), danger: true }))) return;
    try {
      await feeds.stop(c.id);
      setFeed({ on: false });
      setUrl(null);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const levels: FeedLevel[] = ['full', 'titles', 'busy'];
  return (
    <div class="calapps-feed">
      <div class="calapps-feed-head">
        <strong>{c.name}</strong>
        <span class="small muted">
          {!feed ? '…' : feed.on ? [t('calapps.feed_on', { level: t(`cal.level_${feed.level ?? 'busy'}` as 'cal.level_busy') }), feed.read ? t('calapps.feed_read', { when: relative(feed.read) }) : t('calapps.feed_unread')].join(' · ') : t('calapps.feed_off')}
        </span>
      </div>
      {feed && !feed.on && (
        <div class="calapps-new">
          <SelectField label={t('calapps.feed_level')} value={level} onValue={(v) => setLevel(v as FeedLevel)} options={levels.map((l) => ({ value: l, label: t(`cal.level_${l}` as 'cal.level_busy') }))} />
          <Button icon="link" busy={busy} onClick={() => void make(false)}>
            {t('calapps.feed_make')}
          </Button>
        </div>
      )}
      {feed?.on && (
        <div class="cluster">
          <Button size="sm" icon="refresh" busy={busy} onClick={() => void make(true)}>
            {t('calapps.feed_again')}
          </Button>
          <Button size="sm" variant="quiet" icon="trash" onClick={() => void stop()}>
            {t('calapps.feed_stop')}
          </Button>
        </div>
      )}
      {url && (
        <div class="stack-sm">
          <CopyField label={t('calapps.feed_address')} value={url} said={t('calapps.copied_feed')} mono />
          <p class="small muted">{t('calapps.feed_once')}</p>
        </div>
      )}
    </div>
  );
}

/** The feeds of the calendars the person may make one for: their own kept in HomeSM, and the home's for an administrator. */
function Feeds({ person }: { person: string }) {
  const [list, setList] = useState<Calendar[] | null>(null);
  useEffect(() => void request<Calendar[]>('GET', '/calendars').then(setList, () => setList([])), []);
  const mine = (list ?? []).filter((c) => c.source === 'homesm' && (c.owner === person || (c.owner === 'home' && isAdmin.value)));
  return (
    <Card title={t('calapps.feeds')}>
      <p class="muted small">{t('calapps.feeds_text')}</p>
      {!list ? <Spinner /> : mine.length ? <div class="stack">{mine.map((c) => <FeedRow c={c} key={c.id} />)}</div> : <p class="small">{t('calapps.feeds_none')}</p>}
    </Card>
  );
}

export function CalendarAppsPage({ params }: { params: { id: string } }) {
  const id = params.id;
  const [dav, setDav] = useState<Dav | null>(null);
  const [logins, setLogins] = useState<string | undefined>(undefined);
  useEffect(() => {
    void loadPeople();
    request<Dav>('GET', '/calendar/dav').then(setDav, () => setDav(null));
  }, [id]);
  const me = session.value?.person.id;
  const own = me === id;
  const p = people.value?.find((x) => x.id === id);
  if (!own && !isAdmin.value)
    return (
      <div class="page">
        <PageHead title={t('calapps.title')} back={`/people/${enc(id)}`} />
        <Card>
          <Empty icon="lock" title={t('calapps.not_yours')} />
        </Card>
      </div>
    );
  return (
    <div class="page calapps">
      <PageHead title={t('calapps.title')} back={`/people/${enc(id)}`} sub={p?.name} />
      {/* On a narrow screen (a phone set up on itself) the steps come right after the app passwords, and the feeds last. */}
      <div class="device-grid calapps-grid">
        <div class="stack calapps-start">
          <WhatWorks dav={dav} />
          <Passwords person={id} own={own} signIn={p ? p.sign_in !== false : true} dav={dav} onList={(l) => setLogins(l.at(-1)?.login)} />
        </div>
        <div class="stack calapps-how">{(own || isAdmin.value) && <Steps dav={dav} login={own ? logins : undefined} />}</div>
        {own && (
          <div class="stack calapps-feeds">
            <Feeds person={id} />
          </div>
        )}
      </div>
    </div>
  );
}
