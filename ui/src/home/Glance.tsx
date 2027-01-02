// At a glance, on the home screen: the rooms as cards (each room a room card
// that opens its page, in place of its section) when a layer says so, and
// the offer of it, once, in a home of more than 12 rooms; "Often used now"
// (Often.tsx, a chunk of its own) when a layer turns it on, or to offer it.
// The offers are a chunk of their own too (Offers.tsx), loaded only when one
// may be made; an offer answered is kept in the person's own layer at once,
// so it is asked once, and neither is ever switched without asking.
import { useEffect, useState } from 'preact/hooks';
import type { Place } from '../api/types';
import { cx } from '../kit/kit';
import { panel } from '../state/panel';
import { session } from '../state/system';
import { CardView } from './Card';
import { edit } from './editing';
import { arranging, glance, screenLoaded } from './screen';

/** Rooms over this many are offered as cards. */
export const ROOMS_FOR_CARDS = 12;

/** Whether the rooms show as cards. */
export const roomCards = () => glance.value.room_cards === true;

/** A floor's rooms as room cards, each opening its page; moved and hidden while editing as their sections are. */
export function RoomCards({ rooms, order }: { rooms: { room: Place; hidden: boolean }[]; order: string[] }) {
  const E = edit.value;
  const list = rooms.map((x) => x.room);
  if (!rooms.length) return null;
  return (
    <div class="tiles cards room-cards">
      {rooms.map(({ room, hidden }, i) => (
        <div class={cx('cell', 'c-wide', 't-room', hidden && 'is-hidden')} key={room.id}>
          <CardView placed={{ key: room.id, card: { type: 'room', place: room.id } }} where={{ place: room.id }} />
          {arranging.value && E && (
            <div class="room-card-tools">
              <E.RoomTools place={room.id} rooms={list} order={order} i={i} hidden={hidden} />
            </div>
          )}
        </div>
      ))}
    </div>
  );
}

/** Whether an offer may be made: a person signed in, the screen read, not editing, not a wall panel. */
const offering = () => !!session.value && screenLoaded.value && !arranging.value && !panel.value;

/** A chunk loaded once `want` holds. */
function useChunk<T>(want: boolean, load: () => Promise<T>): T | null {
  const [m, setM] = useState<T | null>(null);
  useEffect(() => {
    if (want && !m) void load().then(setM, () => undefined);
  }, [want]);
  return m;
}

/** The rooms as cards, offered once in a home of more than 12 rooms that no layer has chosen for. */
export function RoomsOffer({ count }: { count: number }) {
  const want = glance.value.room_cards === undefined && count > ROOMS_FOR_CARDS && offering();
  const m = useChunk(want, () => import('./Offers'));
  return want && m ? <m.RoomsOffer count={count} /> : null;
}

/** "Often used now": loaded when a layer turns it on, or when none has said and it may be offered. */
export function HomeOften() {
  const on = glance.value.often_used;
  const want = on !== false && offering();
  const m = useChunk(want, () => import('./Often'));
  return want && m ? <m.Often on={on === true} /> : null;
}
