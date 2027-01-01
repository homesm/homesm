// A person's place on the map (docs/contracts/api.md, "Zones and the map"),
// on their page and, for the signed-in person, on the map: whether their own
// phone shares where they are (theirs alone to turn on, and only where the
// browser can tell: a secure page, once it was allowed), and whether those
// who see their presence see them on the map (theirs, as tracking is). The
// following itself is in state/own-location.ts, loaded when it is on.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { PresenceSettings } from '../api/types';
import { Button, Card, SwitchRow } from '../kit/kit';
import { errorText } from '../state/errors';
import { session } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';

type Save = (next: PresenceSettings) => Promise<void>;

const tells = () => 'geolocation' in navigator && window.isSecureContext;

/** Whether this browser was allowed to tell where it is; `undefined` while not known. */
function useAllowed(): [boolean | undefined, (v: boolean) => void] {
  const [allowed, setAllowed] = useState<boolean | undefined>(undefined);
  useEffect(() => {
    if (!tells()) return setAllowed(false);
    navigator.permissions
      ?.query({ name: 'geolocation' as PermissionName })
      .then((st) => {
        setAllowed(st.state === 'granted');
        st.onchange = () => setAllowed(st.state === 'granted');
      })
      .catch(() => setAllowed(undefined));
  }, []);
  return [allowed, setAllowed];
}

/** The two switches, for a person's page; `own` when it is the signed-in person's. */
export function MapSettings({ name, s, save, own }: { name: string; s: PresenceSettings; save: Save; own: boolean }) {
  const [allowed, setAllowed] = useAllowed();
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  if (!s.tracking) return null;
  const on = !!s.own_location;
  const ask = async () => {
    setBusy(true);
    const m = await import('../state/own-location');
    const ok = await m.ask();
    setBusy(false);
    setAllowed(ok);
    setNote(ok ? null : t('onmap.share_denied'));
  };
  const share = async (v: boolean) => {
    setNote(null);
    await save({ ...s, own_location: v });
    const sess = session.peek();
    if (own && sess) session.value = { ...sess, own_location: v ? true : undefined };
    if (v) await ask();
    // Off: the hub forgets the last place at once.
    else (await import('../state/own-location')).stopFollowing();
  };
  const lockedOff = !s.on_map && s.on_map_off_by === 'person' && !own;
  return (
    <>
      {own ? (
        <SwitchRow
          label={t('onmap.share_phone')}
          hint={!tells() ? t('onmap.share_not_secure') : on && allowed ? t('onmap.share_phone_on') : t('onmap.share_phone_hint')}
          checked={on}
          disabled={!tells() && !on}
          onChange={(v) => void share(v)}
        />
      ) : (
        <p class="small muted">{on ? t('onmap.shares_person', { name }) : t('onmap.share_person_hint', { name })}</p>
      )}
      {own && on && tells() && allowed === false && !note && (
        <Button size="sm" icon="pin" busy={busy} onClick={() => void ask()}>
          {t('onmap.share_this_device')}
        </Button>
      )}
      {note && <p class="field-hint">{note}</p>}
      <SwitchRow
        label={own ? t('onmap.show_me') : t('onmap.show_person', { name })}
        hint={lockedOff ? t('onmap.off_by_person', { name }) : own ? t('onmap.show_me_hint') : t('onmap.show_person_hint', { name })}
        checked={s.on_map !== false}
        disabled={lockedOff}
        onChange={(v) => void save({ ...s, on_map: v })}
      />
    </>
  );
}

/** "On the map", a card of a person's page. */
export function MapCard({ name, s, save, own }: { name: string; s: PresenceSettings; save: Save; own: boolean }) {
  if (!s.tracking) return null;
  return (
    <Card title={own ? t('onmap.you') : t('onmap.person', { name })}>
      <MapSettings name={name} s={s} save={save} own={own} />
    </Card>
  );
}

/** The signed-in person's own card on the map, which reads and saves their settings itself. */
export function OwnPlaceCard({ person }: { person: string }) {
  const [s, setS] = useState<PresenceSettings | null>(null);
  useEffect(() => {
    api.presenceSettings(person).then(setS, () => setS(null));
  }, [person]);
  if (!s) return null;
  const save: Save = async (next) => {
    const before = s;
    setS(next);
    try {
      setS(await api.putPresenceSettings(person, next));
    } catch (e) {
      setS(before);
      toast({ tone: 'warn', text: errorText(e) });
      throw e;
    }
  };
  return <MapCard name={session.value?.person.name ?? ''} s={s} save={save} own />;
}
