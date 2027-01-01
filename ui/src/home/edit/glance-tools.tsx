// "At the top" while editing, for the screen at a glance: the rooms as cards
// or in full, and "Often used now" on or off, each a step of Undo.
import { Icon } from '../../kit/icons';
import { rooms } from '../model';
import { session } from '../../state/system';
import { t } from '../../text/t';
import { glance } from '../screen';
import { setChoice } from './ops';

export function GlanceTools() {
  const g = glance.value;
  const cards = g.room_cards === true;
  const often = g.often_used === true;
  return (
    <>
      {rooms.value.length > 1 && (
        <button type="button" class="chip" aria-pressed={cards} onClick={() => setChoice('room_cards', !cards)}>
          <Icon name={cards ? 'check' : 'x'} size={14} />
          {t('glance.room_cards')}
        </button>
      )}
      {session.value && (
        <button type="button" class="chip" aria-pressed={often} onClick={() => setChoice('often_used', !often)}>
          <Icon name={often ? 'check' : 'x'} size={14} />
          {t('glance.often')}
        </button>
      )}
    </>
  );
}
