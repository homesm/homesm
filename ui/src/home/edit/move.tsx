// A card's sheet: "Move to…" (another room, a page, the favourites) and
// "Duplicate". A moved card leaves where it was: a device's card and a card
// of the home's are hidden there, a card of one's own goes. A device's card
// moves to pages and the favourites only: it is in its device's room.
import { SelectField, Button } from '../../kit/kit';
import { toast } from '../../state/toasts';
import { t } from '../../text/t';
import type { Placed, Where } from '../cards';
import { sheet, zoneOf } from '../editing';
import { placeById } from '../model';
import { pageOf } from '../screen';
import { canDuplicate, destinations, duplicateCard, isDeviceCard, moveToOther } from './ops';

/** A list's name for people: a room's or floor's, a page's, the favourites. */
export function whereName(w: Where): string {
  if (w.favourites) return t('arrange.favourites');
  if (w.page) return pageOf(w.page)?.name || t('arrange.page');
  const p = placeById.value.get(w.place!);
  return p?.type === 'home' ? t('home.whole_home') : (p?.name ?? '');
}

export function MoveParts({ where, placed }: { where: Where; placed: Placed }) {
  const to = destinations(where, placed);
  const group = (w: Where) => (w.favourites ? undefined : w.page ? t('arrange.pages') : t('edit.rooms'));
  return (
    <>
      {to.length > 0 && (
        <SelectField
          label={t('edit.move_to')}
          value=""
          placeholder={t('edit.move_choose')}
          hint={isDeviceCard(where, placed) ? t('edit.move_device_hint') : undefined}
          options={to.map((w) => ({ value: zoneOf(w), label: whereName(w), group: group(w) }))}
          onValue={(z) => {
            const w = to.find((x) => zoneOf(x) === z);
            if (!w || !moveToOther(where, placed.key, w)) return;
            sheet.value = null;
            toast({ tone: 'ok', text: t('edit.moved', { name: whereName(w) }) });
          }}
        />
      )}
      {canDuplicate(placed) && (
        <Button
          size="sm"
          icon="copy"
          onClick={() => {
            const key = duplicateCard(where, placed.key);
            if (key) sheet.value = { where, key };
          }}
        >
          {t('edit.duplicate')}
        </Button>
      )}
    </>
  );
}
