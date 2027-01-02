// The home screen's offers, a chunk loaded only when one may be made: the
// rooms as cards, once in a home of more than 12 rooms, and "Often used
// now", once the person has 14 days of activity (Often.tsx). Each is
// answered once, a yes or a no kept in the person's own layer at once.
import { Icon } from '../kit/icons';
import { Button } from '../kit/kit';
import { t } from '../text/t';
import { chooseMine } from './screen';

/** An offer, answered once: a yes and a no. */
function Offer({ title, text, yes, no, onAnswer }: { title: string; text: string; yes: string; no: string; onAnswer: (yes: boolean) => void }) {
  return (
    <article class="card hunch glance-offer">
      <div class="hunch-head">
        <Icon name="sparkles" size={18} />
        <div class="hunch-words">
          <b>{title}</b>
          <span class="small muted">{text}</span>
        </div>
      </div>
      <div class="cluster">
        <Button size="sm" variant="primary" onClick={() => onAnswer(true)}>
          {yes}
        </Button>
        <Button size="sm" variant="quiet" onClick={() => onAnswer(false)}>
          {no}
        </Button>
      </div>
    </article>
  );
}

export function RoomsOffer({ count }: { count: number }) {
  return (
    <Offer
      title={t('glance.rooms_offer_title', { count })}
      text={t('glance.rooms_offer_text')}
      yes={t('glance.rooms_yes')}
      no={t('glance.rooms_no')}
      onAnswer={(yes) => chooseMine((l) => ({ ...l, room_cards: yes }))}
    />
  );
}

export function OftenOffer() {
  return (
    <Offer
      title={t('glance.often_offer_title')}
      text={t('glance.often_offer_text')}
      yes={t('glance.often_yes')}
      no={t('glance.often_no')}
      onAnswer={(yes) => chooseMine((l) => ({ ...l, often_used: yes }))}
    />
  );
}
