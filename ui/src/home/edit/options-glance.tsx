// What the cards at a glance show, in a card's sheet: an energy card's
// device or the whole home; an activity card's place (a room, or the whole
// home) and how many entries, with how many its size has room for. A clock
// has nothing to choose. And, for a device's card among the favourites
// shown as it is in its place, that a change here gives it its own.
import type { Device } from '../../api/types';
import { SelectField } from '../../kit/kit';
import { deviceName } from '../../text/names';
import { t } from '../../text/t';
import { ACTIVITY_FIT, sectionOf, sizeOf, type Card, type CardOf, type CardSize, type Placed, type Where } from '../cards';
import { has, homePlace, placeById, rooms } from '../model';
import { FitHint, sizesFor } from './sizes';
import { shownDevices } from './values';

/** Whether a device measures power or counts energy: one an energy card can show. */
export const measuresEnergy = (d: Device) => d.parts.some((p) => has(p, 'power_measurement') || has(p, 'energy_meter'));

export function EnergyOptions({ card, set }: { card: CardOf<'energy'>; set: (c: Card) => void }) {
  const devs = shownDevices().filter(measuresEnergy);
  return (
    <section class="sheet-section">
      <SelectField
        label={t('edit.energy_of')}
        value={card.device ?? ''}
        options={[{ value: '', label: t('home.whole_home') }, ...devs.map((d) => ({ value: d.id, label: deviceName(d), group: d.place ? placeById.value.get(d.place)?.name : undefined }))]}
        onValue={(id) => {
          const { device: _d, part: _p, ...rest } = card;
          void _d;
          void _p;
          set((id ? { ...rest, device: id } : rest) as Card);
        }}
      />
    </section>
  );
}

export function ActivityOptions({ card, where, set, onSize }: { card: CardOf<'activity'>; where: Where; set: (c: Card) => void; onSize: (s: CardSize) => void }) {
  const home = homePlace.value;
  const here = card.place ?? where.place ?? home?.id ?? '';
  const size = sizeOf(card);
  const items = card.options?.items;
  const counts = [{ value: '', label: t('edit.as_fit') }, ...Array.from({ length: 20 }, (_, i) => ({ value: String(i + 1), label: String(i + 1) }))];
  return (
    <section class="sheet-section">
      <SelectField
        label={t('edit.activity_where')}
        value={here}
        options={[...(home ? [{ value: home.id, label: t('home.whole_home') }] : []), ...rooms.value.map((r) => ({ value: r.id, label: r.name }))]}
        onValue={(id) => {
          const { place: _, ...rest } = card;
          void _;
          // The place it is in is the default; off a place, the whole home is.
          set((id === (where.place ?? home?.id) ? rest : { ...rest, place: id }) as Card);
        }}
      />
      <SelectField
        label={t('edit.entries')}
        value={items ? String(items) : ''}
        options={counts}
        onValue={(v) => set({ ...card, options: v ? { items: Number(v) } : undefined } as Card)}
      />
      <FitHint room={(s) => ACTIVITY_FIT[s]} sizes={sizesFor(card)} size={size} want={items} say={(count) => t('edit.fit_entries', { count })} onSize={onSize} />
    </section>
  );
}

/** A device's card among the favourites, as it is in its place: a change here makes it a card of its own there. */
export function FavouriteNote({ where, placed }: { where: Where; placed: Placed }) {
  if (!where.favourites || !placed.key.startsWith('fav-') || !placed.spec) return null;
  const at = sectionOf(placed.spec.device);
  const place = at ? placeById.value.get(at) : undefined;
  return <p class="small muted">{place ? t('edit.fav_as_in', { place: place.name }) : t('edit.fav_as_own')}</p>;
}
