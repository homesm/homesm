// The dialog that adds a calendar kept in HomeSM, from Devices › Add and
// Settings › Calendar: its name, its colour, whose it is (the home's, for a
// person who may configure the home, or the person's own, which others see
// at `busy` until they share more) and its room; then its page in the
// Calendar tab opens, or, from a tap on the tab's time grid by a person with
// no calendar to add to, the new event's sheet in it. A calendar's events, its import and export are on
// that page (calendar/). Loaded when the dialog first shows.
import { useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api } from '../api/client';
import { edit } from '../calendar/edit';
import { readCalendars } from '../calendar/store';
import { Dialog } from '../kit/dialog';
import { Button, SelectField, TextField, type Option } from '../kit/kit';
import { floorGroups, homePlace } from '../home/model';
import { errorText } from '../state/errors';
import { devices } from '../state/live';
import { COLOURS } from '../state/presence';
import { may, session } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';

/** Adds a calendar and opens it, or hands it to `onMade` (with its text in `description`). */
export function CalendarDialog({ onClose, onMade, description }: { onClose: () => void; onMade?: (id: string) => void; description?: string }) {
  const [, go] = useLocation();
  // The home's calendar, in a place: whoever may configure that place adds it (calendars/api.rs).
  const home = may('configure', { place: homePlace.value?.id });
  const [name, setName] = useState(home ? t('cal.default_name') : (session.value?.person.name ?? t('cal.default_name')));
  const [owner, setOwner] = useState<'home' | 'me'>(home ? 'home' : 'me');
  const [colour, setColour] = useState<(typeof COLOURS)[number]>('green');
  const [place, setPlace] = useState(homePlace.value?.id ?? '');
  const [busy, setBusy] = useState(false);
  const rooms: Option[] = [
    ...(may('configure') ? [{ value: '', label: t('helper.no_room') }] : []),
    ...(homePlace.value ? [{ value: homePlace.value.id, label: t('device.whole_home') }] : []),
    ...floorGroups.value.flatMap((g) => g.rooms.map((r) => ({ value: r.id, label: r.name, group: g.floor?.name }))),
  ];
  const me = session.value?.person.id;
  const save = async () => {
    setBusy(true);
    try {
      const c = await edit.add({ name: name.trim(), colour, ...(owner === 'me' && me ? { owner: me } : {}), ...(place && owner === 'home' ? { place } : {}) });
      const d = await api.device(c.id).catch(() => null);
      if (d) devices.value = [...(devices.peek() ?? []).filter((x) => x.id !== d.id), d];
      onClose();
      if (onMade) {
        await readCalendars(true);
        onMade(c.id);
      } else {
        void readCalendars(true);
        go(`/calendar/${encodeURIComponent(c.id)}`);
      }
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('cal.new')}
      description={description ?? t('cal.new_text')}
      onSubmit={() => name.trim() && void save()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!name.trim()}>
            {t('common.add')}
          </Button>
        </>
      }
    >
      <TextField label={t('device.name')} value={name} onValue={setName} maxLength={60} required autoFocus />
      {home && me && (
        <SelectField
          label={t('cal.whose')}
          hint={owner === 'me' ? t('cal.whose_me_hint') : undefined}
          value={owner}
          onValue={(v) => setOwner(v as 'home' | 'me')}
          options={[
            { value: 'home', label: t('cal.whose_home') },
            { value: 'me', label: t('cal.whose_me') },
          ]}
        />
      )}
      <SelectField label={t('cal.colour')} value={colour} onValue={(v) => setColour(v as (typeof COLOURS)[number])} options={COLOURS.map((c) => ({ value: c, label: t(`colour.${c}`) }))} />
      {owner === 'home' && <SelectField label={t('device.room')} value={place} onValue={setPlace} options={rooms} />}
    </Dialog>
  );
}
