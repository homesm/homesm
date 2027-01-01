// Moving a home (docs/contracts/api.md, "Moving a home"): bringing in a home
// downloaded from another HomeSM (Settings › Backups), moving a home of this
// hub to another one (Settings › Homes) and restoring one home from a backup
// (Settings › Backups). Each dialog shows the core's check first and runs
// only when the person confirms. Loaded when one of them is first opened.
import { useEffect, useRef, useState } from 'preact/hooks';
import { moving } from '../../api/moving';
import type { BackupHomes, HomeImport, HomeRestore, InstallationHome, MoveAway, Operation } from '../../api/types';
import { waitForRestart } from '../../app';
import { confirm, Dialog } from '../../kit/dialog';
import { Button, Pill, Row, Segmented, Spinner, SwitchRow, TextField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { operations, upsertOperation } from '../../state/live';
import { toast } from '../../state/toasts';
import { bytes, dateTime, list, num } from '../../text/format';
import { t } from '../../text/t';
import { zoneText } from '../../text/zone-names';
import { ApiError } from '../../api/client';

/** What went wrong, with the core's own words for a package or backup it refused. */
const failed = (e: unknown, upload = false) =>
  e instanceof ApiError && e.code === 'invalid' && e.detail ? `${errorText(e)} ${e.detail}` : errorText(e, upload);

/** An operation's progress while it runs, and what to do once it ended. */
function useOperation(id: string | null, done: (o: Operation) => void) {
  const op = id ? operations.value.get(id) : undefined;
  useEffect(() => {
    if (op?.ended) done(op);
  }, [op?.ended]);
  return op;
}

/** Names, at most a few, then how many more. */
const names = (xs: string[]) => (xs.length > 6 ? `${list(xs.slice(0, 6))} ${t('move.and_more', { count: num(xs.length - 6) })}` : list(xs));

/** A file chosen through a hidden input. */
function FilePick({ accept, label, onFile, busy }: { accept: string; label: string; onFile: (f: File) => void; busy?: boolean }) {
  const ref = useRef<HTMLInputElement>(null);
  return (
    <>
      <input
        ref={ref}
        type="file"
        accept={accept}
        hidden
        onChange={(e) => {
          const f = (e.target as HTMLInputElement).files?.[0];
          (e.target as HTMLInputElement).value = '';
          if (f) onFile(f);
        }}
      />
      <Button variant="primary" icon="plus" busy={busy} onClick={() => ref.current?.click()}>
        {label}
      </Button>
    </>
  );
}

// ------------------------------------------------------------------ bringing a home in

function ImportCheck({ c }: { c: HomeImport }) {
  const matched = c.devices.filter((d) => d.fate === 'matched');
  const waiting = c.devices.filter((d) => d.fate === 'waiting');
  const people = c.people.filter((p) => p.fate !== 'left_out');
  const left = c.people.filter((p) => p.fate === 'left_out');
  return (
    <div class="stack">
      <p>
        {t('move.package_of', { name: c.home.name, when: dateTime(c.made) })} · {bytes(c.bytes)}
      </p>
      <ul class="small">
        <li>{t('move.brings', { places: num(c.places), devices: num(c.devices.length), documents: num(c.documents), screens: num(c.screens) })}</li>
        {c.home.time_zone && <li>{t('move.own_zone', { zone: zoneText(c.home.time_zone) })}</li>}
        {(c.lists > 0 || c.helpers > 0) && <li>{t('move.brings_own', { lists: num(c.lists), items: num(c.items ?? 0), helpers: num(c.helpers) })}</li>}
        {c.history.readings + c.history.statistics + c.history.activity > 0 && (
          <li>{t('move.brings_history', { readings: num(c.history.readings), statistics: num(c.history.statistics), activity: num(c.history.activity) })}</li>
        )}
      </ul>
      {matched.length > 0 && (
        <p class="small">
          <Pill tone="ok" icon="check">
            {t('move.matched', { count: num(matched.length) })}
          </Pill>{' '}
          {names(matched.map((d) => d.name))}
        </p>
      )}
      {waiting.length > 0 && (
        <div class="small">
          <Pill tone="warn" icon="clock">
            {t('move.waiting', { count: num(waiting.length) })}
          </Pill>{' '}
          {names(waiting.map((d) => (d.why === 'in_use' && d.with ? t('move.in_use', { name: d.name, here: d.with.name }) : d.name)))}
          <p class="muted">{t('move.waiting_text')}</p>
        </div>
      )}
      {people.length > 0 && (
        <p class="small">
          {t('move.people', {
            names: list(people.map((p) => (p.fate === 'matched' && p.as ? t('move.person_matched', { name: p.name, here: p.as.name }) : t('move.person_new', { name: p.name })))),
          })}
        </p>
      )}
      {left.length > 0 && <p class="small muted">{t('move.people_left_out', { names: list(left.map((p) => p.name)) })}</p>}
      {c.skipped > 0 && <p class="small muted">{t('move.skipped', { count: num(c.skipped) })}</p>}
      <p class="small muted">{t('move.restart')}</p>
    </div>
  );
}

/** Settings › Backups › Bring in a home: the file, the check, the run. */
export function BringInDialog({ onClose }: { onClose: () => void }) {
  const [check, setCheck] = useState<HomeImport | null>(null);
  const [loading, setLoading] = useState(true);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [into, setInto] = useState<'new' | 'first'>('new');
  const [name, setName] = useState('');
  const [op, setOp] = useState<string | null>(null);
  const shown = (c: HomeImport) => {
    setCheck(c);
    setName(c.home.name);
    setInto(c.into.includes('first') ? 'first' : 'new');
  };
  // A package sent before still waits.
  useEffect(() => {
    moving.importCheck().then(shown, () => undefined).finally(() => setLoading(false));
  }, []);
  const running = useOperation(op, (o) => {
    if (o.state === 'done') void waitForRestart();
    else {
      setOp(null);
      setError(o.error ?? t('move.failed'));
    }
  });
  const send = async (f: File) => {
    setSending(true);
    setError(null);
    try {
      shown(await moving.sendPackage(f));
    } catch (e) {
      setError(failed(e, true));
    } finally {
      setSending(false);
    }
  };
  const run = async () => {
    setError(null);
    try {
      const o = await moving.importRun({ into, name: name.trim() });
      upsertOperation(o);
      setOp(o.id);
    } catch (e) {
      setError(failed(e));
    }
  };
  const withdraw = async () => {
    try {
      await moving.withdrawImport();
    } catch {
      // Gone already.
    }
    setCheck(null);
  };
  const taken = !!check?.name_taken && into === 'new' && name.trim() === check.home.name;
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('move.bring_title')}
      description={check ? undefined : t('move.bring_text')}
      footer={
        check && !op ? (
          <>
            <Button onClick={() => void withdraw()}>{t('move.other_file')}</Button>
            <Button variant="primary" icon="arrowdown" disabled={!name.trim() || taken} onClick={() => void run()}>
              {t('move.bring_run')}
            </Button>
          </>
        ) : (
          <Button onClick={onClose}>{t('common.close')}</Button>
        )
      }
    >
      {loading ? (
        <Spinner />
      ) : op ? (
        <p role="status">{t('move.bringing', { percent: num(Math.round(running?.progress ?? 0)) })}</p>
      ) : check ? (
        <>
          <ImportCheck c={check} />
          {check.into.includes('first') && (
            <Segmented
              label={t('move.into')}
              value={into}
              onChange={setInto}
              options={[
                { value: 'first', label: t('move.into_first') },
                { value: 'new', label: t('move.into_new') },
              ]}
            />
          )}
          <TextField label={t('move.name')} value={name} onValue={setName} maxLength={60} error={taken ? t('move.name_taken') : null} />
        </>
      ) : (
        <FilePick accept=".homesm-home,.ndjson,application/x-ndjson" label={t('move.choose_file')} busy={sending} onFile={(f) => void send(f)} />
      )}
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

// ------------------------------------------------------------------ moving a home out

/** Settings › Homes › Move to another hub: download it, bring it in there, remove it here. */
export function MoveAwayDialog({ home, onClose, onDone }: { home: InstallationHome; onClose: () => void; onDone: () => void }) {
  const [history, setHistory] = useState(true);
  const [check, setCheck] = useState<MoveAway | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [op, setOp] = useState<string | null>(null);
  const running = useOperation(op, (o) => {
    if (o.state === 'done') {
      toast({ tone: o.error ? 'warn' : 'ok', text: t('move.away_done', { name: home.name }), detail: o.error });
      onDone();
      onClose();
    } else {
      setOp(null);
      setError(o.error ?? t('move.failed'));
    }
  });
  const ask = async () => {
    setError(null);
    try {
      setCheck(await moving.awayCheck(home.id));
    } catch (e) {
      setError(failed(e));
    }
  };
  const run = async () => {
    if (!(await confirm({ title: t('move.away_confirm', { name: home.name }), text: t('move.away_confirm_text'), yes: t('move.away_run'), danger: true }))) return;
    try {
      const o = await moving.moveAway(home.id);
      upsertOperation(o);
      setOp(o.id);
    } catch (e) {
      setError(failed(e));
    }
  };
  const removed = check?.devices.filter((d) => d.fate === 'removed') ?? [];
  const off = removed.filter((d) => d.module_running === false);
  return (
    <Dialog open onClose={onClose} title={t('move.away_title', { name: home.name })} description={t('move.away_text')} footer={<Button onClick={onClose}>{t('common.close')}</Button>}>
      <ol class="stack">
        <li>
          <strong>{t('move.away_step1')}</strong>
          <SwitchRow label={t('move.with_history')} hint={t('move.with_history_hint')} checked={history} onChange={setHistory} />
          <a class="btn btn-secondary" href={moving.packageUrl(home.id, history)} download>
            {t('move.download')}
          </a>
        </li>
        <li>
          <strong>{t('move.away_step2')}</strong>
          <p class="muted small">{t('move.away_step2_text')}</p>
        </li>
        <li>
          <strong>{t('move.away_step3')}</strong>
          {!check ? (
            <div>
              <Button onClick={() => void ask()}>{t('move.away_check')}</Button>
            </div>
          ) : op ? (
            <p role="status">{t('move.removing', { percent: num(Math.round(running?.progress ?? 0)) })}</p>
          ) : (
            <>
              <ul class="small">
                <li>{t('move.away_devices', { removed: num(removed.length), deleted: num(check.devices.length - removed.length) })}</li>
                <li>{t('move.away_documents', { documents: num(check.documents), screens: num(check.screens), lists: num(check.lists) })}</li>
                <li>{t('move.away_history', { values: num(check.history), tokens: num(check.tokens), people: num(check.people) })}</li>
              </ul>
              {off.length > 0 && <p class="small">{t('move.away_off', { names: names(off.map((d) => d.name)) })}</p>}
              {/* While it keeps chat the run is refused (MoveAway.chat): said, and not offered. */}
              {check.chat ? (
                <p class="attention small" role="status">
                  {t('move.away_chat')}
                </p>
              ) : (
                <div>
                  <Button variant="danger" icon="trash" onClick={() => void run()}>
                    {t('move.away_run')}
                  </Button>
                </div>
              )}
            </>
          )}
        </li>
      </ol>
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

// ------------------------------------------------------------------ restoring one home

function RestoreCheck({ c }: { c: HomeRestore }) {
  const by = (f: string) => c.devices.filter((d) => d.fate === f).map((d) => d.name);
  const [waiting, elsewhere, stays] = [by('waiting'), by('elsewhere'), by('stays')];
  return (
    <div class="stack small">
      {c.fixtures_only ? (
        <p>{t('move.restore_fixtures')}</p>
      ) : (
        <ul>
          <li>{t('move.restore_places', { back: num(c.places.back), removed: num(c.places.removed) })}</li>
          <li>{t('move.restore_documents', { back: num(c.documents.back), removed: num(c.documents.removed), screens: num(c.screens) })}</li>
          <li>{t('move.restore_devices', { count: num(by('restored').length) })}</li>
          {c.time_zone && <li>{t('move.own_zone', { zone: zoneText(c.time_zone) })}</li>}
        </ul>
      )}
      {waiting.length > 0 && <p>{t('move.restore_waiting', { names: names(waiting) })}</p>}
      {elsewhere.length > 0 && <p>{t('move.restore_elsewhere', { names: names(elsewhere) })}</p>}
      {stays.length > 0 && <p>{t('move.restore_stays', { names: names(stays) })}</p>}
      {/* The home's chat as the restore gives it (HomeRestore.chat; left out: none). */}
      <p>{t(c.chat === 'kept' ? 'move.restore_chat_kept' : c.chat === 'restored' ? 'move.restore_chat_restored' : 'move.restore_chat_none')}</p>
      <p class="muted">{t('move.restore_keeps')}</p>
    </div>
  );
}

/** Settings › Backups › One home…: a home of a backup, its check, the run. */
export function RestoreHomeDialog({ backup, onClose }: { backup: string; onClose: () => void }) {
  const [homes, setHomes] = useState<BackupHomes | null>(null);
  const [check, setCheck] = useState<HomeRestore | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [op, setOp] = useState<string | null>(null);
  useEffect(() => {
    moving.backupHomes(backup).then(setHomes, (e) => setError(failed(e)));
  }, [backup]);
  const running = useOperation(op, (o) => {
    if (o.state === 'done') void waitForRestart();
    else {
      setOp(null);
      setError(o.error ?? t('move.failed'));
    }
  });
  const pick = async (home: string) => {
    setError(null);
    try {
      setCheck(await moving.restoreCheck(backup, home));
    } catch (e) {
      setError(failed(e));
    }
  };
  const run = async () => {
    if (!check) return;
    if (!(await confirm({ title: t('move.restore_confirm', { name: check.home.name, when: dateTime(check.created) }), text: t('move.restore_confirm_text'), yes: t('backup.restore'), danger: true }))) return;
    try {
      const o = await moving.restoreHome(backup, check.home.id);
      upsertOperation(o);
      setOp(o.id);
    } catch (e) {
      setError(failed(e));
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={check ? t('move.restore_title', { name: check.home.name }) : t('move.restore_pick')}
      description={homes ? t('move.restore_of', { when: dateTime(homes.created) }) : undefined}
      footer={
        <>
          {check && !op && <Button onClick={() => setCheck(null)}>{t('common.back')}</Button>}
          {check && !op ? (
            <Button variant="danger" icon="refresh" onClick={() => void run()}>
              {t('backup.restore')}
            </Button>
          ) : (
            <Button onClick={onClose}>{t('common.close')}</Button>
          )}
        </>
      }
    >
      {op ? (
        <p role="status">{t('move.restoring', { percent: num(Math.round(running?.progress ?? 0)) })}</p>
      ) : check ? (
        <RestoreCheck c={check} />
      ) : homes?.installation === 'other' ? (
        <p>{t('move.restore_other')}</p>
      ) : homes ? (
        <div class="list">
          {homes.homes.map((h) => (
            <Row
              key={h.id}
              icon="home"
              title={h.name}
              sub={[t('here.devices', { count: h.devices }), h.here ? null : t('move.restore_gone')].filter(Boolean).join(' · ')}
              end={
                <Button size="sm" onClick={() => void pick(h.id)}>
                  {t('move.restore_choose')}
                </Button>
              }
            />
          ))}
        </div>
      ) : (
        !error && <Spinner />
      )}
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

/** Settings › Backups › One home from a file…: the backup is sent, then one of its homes is chosen. */
export function RestoreFileDialog({ onClose }: { onClose: () => void }) {
  const [sent, setSent] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (sent) return <RestoreHomeDialog backup="uploaded" onClose={onClose} />;
  const send = async (f: File) => {
    setBusy(true);
    setError(null);
    try {
      await moving.sendBackup(f);
      setSent(true);
    } catch (e) {
      setError(failed(e, true));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog open onClose={onClose} title={t('move.restore_pick')} description={t('move.restore_file_text')} footer={<Button onClick={onClose}>{t('common.cancel')}</Button>}>
      <FilePick accept=".tar,application/x-tar" label={t('move.choose_backup')} busy={busy} onFile={(f) => void send(f)} />
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}
