// A card while the home screen is arranged: the button over it that opens its
// sheet and by which it is dragged, "Add a card", last in a grid, and the
// name a card goes by. With the editing part, so that the first load carries
// none of it.
import { Icon } from '../../kit/icons';
import { kindName } from '../../text/names';
import { t } from '../../text/t';
import type { Placed, Where } from '../cards';
import { siteOf } from '../cards/web';
import { madeCards } from '../made';
import { gallery, sheet } from '../editing';
import { deviceById, placeById } from '../model';
import { draggedJustNow } from './drag';
import { dragCard } from './Edit';

/** The name a card goes by in labels: its own, its device's or place's, its words, else what a card of its type is called. */
export function labelOf(p: Placed, where?: Where): string {
  const c = p.card;
  if (c.name) return c.name;
  if (p.spec) return p.spec.device.name;
  const d = c.device ? deviceById.value.get(c.device) : undefined;
  if (d) return d.name;
  if (c.type === 'room' || c.type === 'group' || c.type === 'plan') {
    const place = placeById.value.get(c.place ?? (c.type === 'plan' ? '' : (where?.place ?? '')));
    if (place) return c.type === 'group' ? `${kindName(c.options.kind, true)} · ${place.name}` : place.name;
  }
  if (c.type === 'text') return c.options.text.slice(0, 40);
  if (c.type === 'web') return siteOf(c.options.url);
  if (c.type === 'marketplace') return madeCards.value?.find((x) => x.item === c.options.item)?.document.name ?? t('edit.type_marketplace');
  return t(`edit.type_${c.type}`);
}

/** The button over a card: a tap opens its sheet, held or drawn it moves. */
export function CellEdit({ placed, where }: { placed: Placed; where: Where }) {
  return (
    <button
      type="button"
      class="cell-edit"
      aria-label={t('edit.change_card', { name: labelOf(placed, where) })}
      onClick={() => {
        if (!draggedJustNow()) sheet.value = { where, key: placed.key };
      }}
      onPointerDown={(e) => dragCard(e, e.currentTarget.parentElement!, where, placed)}
    >
      <span class="cell-edit-mark">
        <Icon name={placed.hidden ? 'eyeoff' : placed.card.when ? 'filter' : 'pencil'} size={16} />
      </span>
    </button>
  );
}

/** "Add a card", last in a grid. */
export const AddCard = ({ where }: { where: Where }) => (
  <button type="button" class="cell c-full cell-add" onClick={() => (gallery.value = where)}>
    <Icon name="plus" size={20} />
    <span>{t('edit.add_card')}</span>
  </button>
);
