// A home's own time zone and location, with more than one home: in Settings ›
// Homes and on the Building page for those who may set it, and in a home's
// own Settings › Home when it is not the first (docs/contracts/api.md, "A
// home's time zone and location"). The same as the first home, whose are the
// installation's, or its own; the home's rules, hours and screens follow at
// once.
import { useState } from 'preact/hooks';
import { api } from '../../api/client';
import type { HomeChange, InstallationHome } from '../../api/types';
import { Dialog } from '../../kit/dialog';
import { Button, SelectField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { toast } from '../../state/toasts';
import { t } from '../../text/t';
import { zoneText } from '../../text/zone-names';
import { PlaceFields, usePlace, ZoneField } from './Where';

/** What a home's row says of its time: its own zone, when it has one. */
export function ownTime(h: InstallationHome): string | null {
  return h.time_zone ? t('hometime.own_short', { zone: zoneText(h.time_zone) }) : null;
}

/** Whether a home may have a time of its own here: not the first, and only with several homes. */
export const hasTime = (h: InstallationHome) => !h.first && h.effective !== undefined;

/** A home's choice as it is being edited: the first home's, or its own zone and location. */
export function useHomeTime(home: InstallationHome, first?: InstallationHome) {
  const [own, setOwn] = useState(home.time_zone || home.location ? 'own' : 'shared');
  const [zone, setZone] = useState(home.time_zone ?? first?.effective?.time_zone ?? home.effective?.time_zone ?? '');
  // Left empty, the first home's location is used.
  const place = usePlace(home.location);
  const ok = own !== 'own' || (!!zone && place.ok);
  const body: HomeChange = own === 'own' ? { time_zone: zone, location: place.value } : { time_zone: null, location: null };
  // Whether saving would change what the home has.
  const was = JSON.stringify([home.time_zone ?? null, home.location ?? null]);
  const changed = JSON.stringify([body.time_zone ?? null, body.location ?? null]) !== was;
  return { home, first, own, setOwn, zone, setZone, place, ok, body, changed };
}

/** The choice and, for its own, the zone and location fields. */
export function HomeTimeFields({ time }: { time: ReturnType<typeof useHomeTime> }) {
  const { first, own } = time;
  const shared = first?.effective?.time_zone;
  return (
    <>
      <SelectField
        label={t('hometime.which')}
        value={own}
        onValue={time.setOwn}
        options={[
          { value: 'shared', label: first && shared ? t('hometime.like', { name: first.name, zone: zoneText(shared) }) : t('hometime.like_first') },
          { value: 'own', label: t('hometime.own') },
        ]}
      />
      {own === 'own' && (
        <>
          <ZoneField value={time.zone} onValue={time.setZone} />
          <PlaceFields place={time.place} zone={time.zone} />
          <p class="muted small">{first ? t('hometime.place_empty', { name: first.name }) : t('hometime.place_empty_first')}</p>
        </>
      )}
    </>
  );
}

export function HomeTimeDialog({ home, first, onClose, onDone }: { home: InstallationHome; first?: InstallationHome; onClose: () => void; onDone: () => void }) {
  const time = useHomeTime(home, first);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.changeInstallationHome(home.id, time.body);
      toast({ tone: 'ok', text: t('common.saved') });
      onDone();
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('hometime.title', { name: home.name })}
      description={t('hometime.text')}
      onSubmit={() => {
        if (time.ok) void save();
      }}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!time.ok}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <HomeTimeFields time={time} />
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}
