// Moving out of a flat (docs/contracts/api.md, "Moving in and moving out"):
// the check of what happens (who leaves and whether they keep a sign-in here,
// what goes, each device's fate), now or at a time within 90 days, and the
// move-out that waits with the way to withdraw it; a flat that keeps chat
// is told that its chat is erased with its pictures, and that its members
// are told and can save theirs until then. For the building's
// administrators (Building › Move out…) and for a flat's own administrators
// (Settings › The building), who may leave their own devices to the flat.
import { useEffect, useState } from 'preact/hooks';
import { moves } from '../api/building';
import type { MoveOut } from '../api/types';
import { Dialog } from '../kit/dialog';
import { Button, Row, Segmented, Spinner, Switch, TextField } from '../kit/kit';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { dateTime, num } from '../text/format';
import { t } from '../text/t';

/** A time a day ahead, as a `datetime-local` field shows it. */
function tomorrow(): string {
  const d = new Date(Date.now() + 86_400_000);
  d.setSeconds(0, 0);
  return new Date(d.getTime() - d.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
}

/** `home` for the building's administrators; left out, this flat's own. */
export function MoveOutDialog({ home, name, onClose, onDone }: { home?: string; name: string; onClose: () => void; onDone: () => void }) {
  const [check, setCheck] = useState<MoveOut | null>(null);
  const [when, setWhen] = useState<'now' | 'later'>('later');
  const [at, setAt] = useState(tomorrow);
  const [keep, setKeep] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    moves.check(home).then(setCheck, (e) => setError(errorText(e)));
  }, [home]);
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      await moves.moveOut(home, when === 'now' ? { keep } : { at: new Date(at).toISOString(), keep });
      toast({ tone: 'ok', text: when === 'now' ? t('building.move_out_started') : t('building.move_out_kept') });
      onDone();
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const withdraw = async () => {
    try {
      await moves.withdrawMoveOut(home);
      toast({ tone: 'ok', text: t('building.withdrawn') });
      onDone();
      onClose();
    } catch (e) {
      setError(errorText(e));
    }
  };
  const c = check;
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('building.move_out_title', { name })}
      description={t('building.move_out_text')}
      onSubmit={() => void submit()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="danger" busy={busy} disabled={!c || (when === 'later' && !at)}>
            {when === 'now' ? t('building.move_out_now') : t('building.move_out_at')}
          </Button>
        </>
      }
    >
      {!c && !error && <Spinner />}
      {c?.at && (
        <Row icon="clock" title={t('building.moving_out', { when: dateTime(c.at) })} sub={c.by_name} end={<Button size="sm" onClick={() => void withdraw()}>{t('building.withdraw')}</Button>} />
      )}
      {c && (
        <>
          <p class="small">
            <strong>{t('building.leaving')}</strong>
          </p>
          {c.people.map((p) => (
            <Row key={p.id} icon="user" title={p.name} sub={p.stays ? t('building.keeps_sign_in') : t('building.loses_sign_in')} />
          ))}
          <p class="muted small">{t('building.what_goes', { documents: num(c.documents), screens: num(c.screens), lists: num(c.lists), values: num(c.history) })}</p>
          {/* Its chat is a fixed step of the run (MoveOut.chat): erased with its pictures, its members told meanwhile (A75). */}
          {c.chat && <p class="muted small">{t('building.move_out_chat')}</p>}
          {c.devices.map((d) => (
            <Row
              key={d.id}
              icon={d.fate === 'stays' || keep.includes(d.id) ? 'home' : d.fate === 'removed' ? 'plug' : 'trash'}
              title={d.name}
              sub={[keep.includes(d.id) ? t('building.fate_stays') : t(`building.fate_${d.fate}`), d.fate === 'removed' && d.module_running === false ? t('building.not_running') : null].filter(Boolean).join(' · ')}
              tone={d.fate === 'removed' && d.module_running === false ? 'warn' : undefined}
              end={
                !home &&
                d.fate === 'removed' && (
                  <Switch label={t('building.leave_to_flat')} size="sm" checked={keep.includes(d.id)} onChange={(on) => setKeep(on ? [...keep, d.id] : keep.filter((x) => x !== d.id))} />
                )
              }
            />
          ))}
          <Segmented
            label={t('building.when')}
            value={when}
            onChange={setWhen}
            options={[
              { value: 'later', label: t('building.later') },
              { value: 'now', label: t('building.now') },
            ]}
          />
          {when === 'later' && <TextField label={t('building.at')} type="datetime-local" value={at} onValue={setAt} required />}
        </>
      )}
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}
