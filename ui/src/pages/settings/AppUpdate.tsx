// Settings › Updates, HomeSM's own update (docs/development/ui.md, "Updates
// of HomeSM"): the version that runs and when a newer one was last looked
// for, "Version X is available" with what is new and "Update" behind one
// question, the steps while it installs, how the last update ended, the
// reason when nothing can be offered, the channel, and whether HomeSM looks
// by itself. For an administrator of the installation. Opening it looks for
// a new version, unless that is turned off; every change arrives on the
// topic `update`.
import { useEffect, useState } from 'preact/hooks';
import { request } from '../../api/client';
import type { Update, UpdateSettings } from '../../api/types';
import { waitForRestart } from '../../app';
import { confirm } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Button, Card, Meter, SelectField, Spinner, SwitchRow } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { update } from '../../state/live';
import { technical } from '../../state/menu';
import { toast } from '../../state/toasts';
import { bytes, date, relative } from '../../text/format';
import { t } from '../../text/t';

type Release = { version: string; build?: string };

/** A release as it is named: its version, with the commit where the version alone does not tell builds apart, beside another build of the same version (a developer's own). */
function named(u: Update, r: Release): string {
  const other = r === u.installed ? (u.available ?? u.install ?? u.last) : u.installed;
  const same = other?.version === r.version && other.build !== r.build;
  return r.build && (same || technical.value) ? `${r.version} (${r.build.slice(0, 7)})` : r.version;
}

const https = (address: string | undefined) => (address && /^https:\/\//.test(address) ? address : undefined);

/** Why nothing can be offered. A demo never shows this page (demo/InYourHome.tsx). */
function Problem({ u }: { u: Update }) {
  const p = u.problem;
  if (!p || p.code === 'demo') return null;
  return (
    <div class={`notice ${p.code === 'off' ? 'tone-info' : 'tone-warn'}`} role="status">
      <Icon name="info" size={18} />
      <div class="notice-body">
        <span>{t(p.code === 'unreachable' ? 'firmware.check_failed' : `appupdate.problem.${p.code}`)}</span>
        {technical.value && p.message && <span class="muted small">{p.word ? `${p.word}: ${p.message}` : p.message}</span>}
      </div>
    </div>
  );
}

/** An update that installs: its step, and the bytes while the release is fetched. */
function Installing({ u }: { u: Update }) {
  const i = u.install;
  if (!i) return null;
  const version = named(u, i);
  return (
    <div class="stack-sm" role="status" aria-live="polite">
      <p>
        <Spinner /> {t(`appupdate.state.${i.state}`, { version })}
      </p>
      {i.state === 'downloading' && i.bytes_total ? (
        <>
          <Meter value={i.bytes_done ?? 0} max={i.bytes_total} label={t('appupdate.state.downloading', { version })} />
          <p class="muted small">{t('appupdate.bytes', { done: bytes(i.bytes_done ?? 0), total: bytes(i.bytes_total) })}</p>
        </>
      ) : null}
    </div>
  );
}

/** What runs: since when, where an update put it there. */
function Installed({ u }: { u: Update }) {
  const l = u.last;
  const version = named(u, u.installed);
  if (l?.outcome === 'installed' && l.build === u.installed.build) return <p>{t('appupdate.last.installed', { version, when: relative(l.at) })}</p>;
  return <p>{t('appupdate.installed', { version })}</p>;
}

/** The last update, when it was not installed, and why. */
function Failed({ u }: { u: Update }) {
  const l = u.last;
  if (l?.outcome !== 'failed' || u.install) return null;
  return (
    <div class="notice tone-warn" role="status">
      <Icon name="info" size={18} />
      <div class="notice-body">
        <span>{t('appupdate.last.failed', { version: named(u, l), when: relative(l.at) })}</span>
        {l.reason && <span>{t(`appupdate.reason.${l.reason}`)}</span>}
        {technical.value && l.detail && <span class="muted small">{l.detail}</span>}
      </div>
    </div>
  );
}

/** Whether what the last look found still says what is new: it is a day old at most while HomeSM looks by itself. */
const fresh = (u: Update) => !!u.checked && (u.automatic || Date.now() - Date.parse(u.checked) < 24 * 3600 * 1000);

/** About how many lines of a phone a line of the notes takes. */
const rows = (line: string) => Math.ceil(line.length / 45);
/** The lines shown of long notes; notes a little longer are shown whole. */
const SHOWN = 10;

/** What is new, as the release says it: plain text, in English; lines that begin with "- " are a list. Long notes are folded. */
function Changes({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  const lines = text
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);
  let shown = lines;
  if (!open && lines.reduce((n, l) => n + rows(l), 0) > SHOWN * 1.5) {
    let room = SHOWN;
    shown = lines.filter((l, i) => (room -= rows(l)) >= 0 || !i);
  }
  // Points that follow each other are one list.
  const parts: (string | string[])[] = [];
  for (const line of shown) {
    const last = parts.at(-1);
    if (!line.startsWith('- ')) parts.push(line);
    else if (Array.isArray(last)) last.push(line.slice(2));
    else parts.push([line.slice(2)]);
  }
  return (
    <>
      <h3 class="control-title">{t('appupdate.notes')}</h3>
      <div class="stack-sm small" lang="en">
        {parts.map((part) =>
          Array.isArray(part) ? (
            <ul>
              {part.map((point) => (
                <li>{point}</li>
              ))}
            </ul>
          ) : (
            <p>{part}</p>
          ),
        )}
      </div>
      {shown.length < lines.length && (
        <div>
          <Button size="sm" variant="quiet" onClick={() => setOpen(true)}>
            {t('common.show_more')}
          </Button>
        </div>
      )}
    </>
  );
}

/** What is on offer: what is new, and "Update" where HomeSM installs it, or "Download" in the Android app. */
function Available({ u, busy, install }: { u: Update; busy: boolean; install: () => void }) {
  const a = u.available;
  if (!a || u.install) return null;
  const notes = https(a.notes);
  const download = https(a.download);
  return (
    <section class="app-offer stack-sm">
      <strong>{t('appupdate.available', { version: named(u, a) })}</strong>
      <p class="muted small">
        {t('appupdate.released', { when: date(a.released) })}
        {a.bytes ? ` · ${bytes(a.bytes)}` : ''}
      </p>
      {a.changes && <Changes text={a.changes} />}
      {notes && (
        <p class="small">
          <a href={notes} target="_blank" rel="noopener noreferrer">
            {t('appupdate.notes_full')}
          </a>
        </p>
      )}
      {u.installs_itself ? (
        a.bytes ? (
          <div>
            <Button variant="primary" icon="arrowup" busy={busy} onClick={install}>
              {t('updates.install')}
            </Button>
          </div>
        ) : (
          <p class="muted">{t('appupdate.no_file')}</p>
        )
      ) : (
        download && (
          <>
            <div>
              <a class="btn btn-primary" href={download} target="_blank" rel="noopener noreferrer">
                <Icon name="arrowdown" size={18} />
                <span class="btn-label">{t('backup.download')}</span>
              </a>
            </div>
            <p class="muted small">{t('appupdate.android')}</p>
          </>
        )
      )}
    </section>
  );
}

export function AppUpdateSection() {
  const u = update.value;
  const [busy, setBusy] = useState<'look' | 'install' | 'set' | null>(null);
  const [error, setError] = useState<string | null>(null);
  const take = (x: Update) => {
    update.value = x;
    setError(null);
  };
  const read = () => request<Update>('GET', '/system/update').then(take, (e) => setError(errorText(e)));
  const look = async (said: boolean) => {
    setBusy('look');
    try {
      take(await request<Update>('POST', '/system/update/check'));
    } catch (e) {
      if (said) toast({ tone: 'warn', text: errorText(e) });
      else await read();
    } finally {
      setBusy(null);
    }
  };
  // Opening the page looks for a new version, where HomeSM looks by itself; the core looks at most once a minute.
  useEffect(() => {
    void (async () => {
      if (!update.value) await read();
      if (update.value?.automatic) await look(false);
    })();
  }, []);
  // HomeSM stops to start the new version: the page waits for it and loads again, with the new version's own files.
  const state = u?.install?.state;
  useEffect(() => {
    if (state === 'restarting') void waitForRestart();
  }, [state]);

  if (!u)
    return (
      <Card title={t('appupdate.title')}>
        {error ? (
          <p class="field-error" role="alert">
            {error}
          </p>
        ) : (
          <Spinner label={t('common.loading')} />
        )}
      </Card>
    );

  const install = async () => {
    const a = u.available;
    if (!a) return;
    const yes = await confirm({
      title: t('appupdate.confirm_title', { version: named(u, a) }),
      text: t('appupdate.confirm_text', { size: bytes(a.bytes), count: a.minutes ?? 1 }),
      yes: t('updates.install'),
      no: t('presence.ask_no'),
    });
    if (!yes) return;
    setBusy('install');
    try {
      take(await request<Update>('POST', '/system/update/install', { version: a.version, build: a.build }));
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
      void read();
    } finally {
      setBusy(null);
    }
  };
  const set = async (change: UpdateSettings) => {
    setBusy('set');
    try {
      take(await request<Update>('PATCH', '/system/update', change));
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(null);
    }
  };
  const looks = u.problem?.code !== 'off';
  return (
    <Card
      class="updates-card"
      title={t('appupdate.title')}
      actions={
        looks &&
        !u.install && (
          <Button size="sm" icon="search" busy={busy === 'look'} onClick={() => void look(true)}>
            {busy === 'look' ? t('updates.checking') : t('updates.check')}
          </Button>
        )
      }
    >
      <p class="muted small">{t('appupdate.intro')}</p>
      <div>
        <Installed u={u} />
        {looks && <p class="muted small">{u.checked ? t('updates.checked', { when: relative(u.checked) }) : t('updates.never')}</p>}
      </div>
      <Problem u={u} />
      <Installing u={u} />
      <Failed u={u} />
      <Available u={u} busy={busy === 'install'} install={() => void install()} />
      {!u.available && !u.install && !u.problem && fresh(u) && (
        <p>
          <Icon name="check" size={16} class="updates-ok" /> {t('appupdate.current')}
        </p>
      )}
      {looks && (
        <SelectField
          label={t('appupdate.channel')}
          hint={t(`appupdate.channel_hint.${u.channel}`)}
          value={u.channel}
          disabled={!!u.install || busy === 'set'}
          onValue={(v) => void set({ channel: v as Update['channel'] })}
          options={(['stable', 'beta', 'dev'] as const).map((c) => ({ value: c, label: t(`appupdate.channel.${c}`) }))}
        />
      )}
      {looks && (
        <SwitchRow
          label={t('appupdate.automatic')}
          hint={u.automatic && t('appupdate.automatic_hint')}
          checked={u.automatic}
          disabled={!!u.install || busy === 'set'}
          onChange={(automatic) => void set({ automatic })}
        />
      )}
    </Card>
  );
}
