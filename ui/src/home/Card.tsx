// One card in a room's or a page's grid, at its size in grid units. A
// device's card is its tile (Tile.tsx) and is in the first load; the other
// types are chunks of their own (cards/Cards.tsx; those in APART each apart,
// the Today and chores cards together), loaded with the first one shown, its
// cell keeping its size meanwhile. While editing, a card is one
// button that opens its sheet (home/edit/cells.tsx), and is dragged by touch (held) or mouse
// (home/edit/drag.ts): the list it would go into opens a gap there. A
// filter card is its tiles (cards/filter.tsx, a chunk loaded with the first
// one), and one card while editing. A card's tap and hold (act.ts) go to its
// tile or its frame. An energy card shows only while energy is on in the
// home, as a card whose condition does not hold.
import { signal } from '@preact/signals';
import type { ComponentType } from 'preact';
import { useRef } from 'preact/hooks';
import { cx } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { energyOn } from '../state/system';
import type { CardProps } from './cards/frame';
import { sizeOf, type Card, type CardSize, type CardType, type Placed, type Where } from './cards';
import { dragging, edit, zoneOf } from './editing';
import { arranging } from './screen';
import { holds } from './when';
import { Tile } from './Tile';
import { ActsOf } from './act';

const Other = lazyPart(() => import('./cards/Cards').then((m) => m.OtherCard));
/** The types with a chunk of their own, each loaded with the first one shown; OtherCard has the rest. */
const APART: { [T in CardType]?: ComponentType<CardProps<T>> } = {
  energy: lazyPart(() => import('./cards/energy').then((m) => m.EnergyCard)),
  clock: lazyPart(() => import('./cards/clock').then((m) => m.ClockCard)),
  activity: lazyPart(() => import('./cards/activity').then((m) => m.ActivityCard)),
  today: lazyPart(() => import('./cards/lists').then((m) => m.TodayCard)),
  chores: lazyPart(() => import('./cards/lists').then((m) => m.ChoresCard)),
  radar: lazyPart(() => import('./cards/radar').then((m) => m.RadarCard)),
  map: lazyPart(() => import('./cards/map').then((m) => m.MapCard)),
  // Chat's own part (chat/Pages.tsx, which holds chat/Card.tsx): nothing of it is in the first load but this door.
  chat: lazyPart(() => import('../chat/Pages').then((m) => m.ChatCard)),
  agenda: lazyPart(() => import('./cards/agenda').then((m) => m.AgendaCard)),
  camera: lazyPart(() => import('./cards/camera').then((m) => m.CameraCard)),
  plan: lazyPart(() => import('./cards/plan').then((m) => m.PlanCard)),
  web: lazyPart(() => import('./cards/web').then((m) => m.WebCard)),
  picture: lazyPart(() => import('./cards/picture').then((m) => m.PictureCard)),
  marketplace: lazyPart(() => import('./cards/marketplace').then((m) => m.MadeCardView)),
};

/** The filter card's chunk, once loaded. */
const filterChunk = signal<typeof import('./cards/filter') | null>(null);
let filterLoading = false;
function loadFilter() {
  if (filterLoading) return;
  filterLoading = true;
  import('./cards/filter').then(
    (m) => (filterChunk.value = m),
    () => (filterLoading = false),
  );
}

/** A card as it shows. */
export function CardView({ placed, where }: { placed: Placed; where?: Where }) {
  const { card, spec } = placed;
  if (card.type === 'device' && spec) return <Tile spec={spec} look={{ name: card.name, show: card.options?.show, controls: card.options?.controls, size: sizeOf(card), tap: card.tap, hold: card.hold }} />;
  const room = card.type === 'room' ? (card.place ?? where?.place) : undefined;
  const open = card.device ? `/device/${card.device}` : room ? `/room/${room}` : undefined;
  const Apart = APART[card.type] as ComponentType<{ card: Card; size: CardSize; where?: Where }> | undefined;
  return (
    <ActsOf.Provider value={{ tap: card.tap, hold: card.hold, open }}>{Apart ? <Apart card={card} size={sizeOf(card)} where={where} /> : <Other card={card} spec={spec} where={where} />}</ActsOf.Provider>
  );
}

export function CardCell({ placed, where }: { placed: Placed; where: Where }) {
  const editing = arranging.value;
  const E = edit.value;
  // A card shown only when its condition holds, an energy card only while energy is on; while arranging it is there, marked.
  const unmet = !holds(placed.card.when) || (placed.card.type === 'energy' && !energyOn.value);
  if (unmet && !editing) return null;
  const d = dragging.value;
  const lifted = !!d && d.from === zoneOf(where) && d.key === placed.key;
  const size = sizeOf(placed.card);
  return (
    <div class={cx('cell', `c-${size}`, `t-${placed.card.type}`, placed.hidden && 'is-hidden', unmet && 'is-unmet', editing && 'is-editing', lifted && 'is-lifted')} data-key={editing ? placed.key : undefined}>
      <div class="cell-view" inert={editing}>
        <CardView placed={placed} where={where} />
      </div>
      {editing && E && <E.CellEdit placed={placed} where={where} />}
    </div>
  );
}

/** What a card's cell is given, and what that was made from but for its device (a device that changes is another object). */
interface Given {
  placed: Placed;
  where: Where;
  from: string;
}

/**
 * A list's cards, with the gap a dragged card would go into. The lists are
 * made anew when any device of the home changes: a card that came out as it
 * was gives its cell what it had, and Preact leaves that cell alone.
 */
export function Cells({ cards, where }: { cards: Placed[]; where: Where }) {
  const d = dragging.value;
  const zone = zoneOf(where);
  const before = useRef(new Map<string, Given>());
  const given = new Map<string, Given>();
  const cell = (x: Placed) => {
    const from = JSON.stringify([zone, x.card, x.spec?.key, x.spec?.kind, x.hidden, x.tile, x.from]);
    const was = before.current.get(x.key);
    const g = was?.from === from && was.placed.spec?.device === x.spec?.device ? was : { placed: x, where, from };
    given.set(x.key, g);
    return <CardCell placed={g.placed} where={g.where} key={x.key} />;
  };
  // A filter card is its tiles, but while editing, where it is one card to change and move.
  const out = cards.flatMap((x) => {
    if (x.card.type !== 'filter' || arranging.value) return [cell(x)];
    const m = filterChunk.value;
    if (!m) {
      loadFilter();
      return [];
    }
    return m.filled(x, where).map(cell);
  });
  before.current = given;
  if (d && d.to === zone) {
    // The gap counts the cards without the one lifted, which keeps its cell.
    let seen = 0;
    let at = out.length;
    for (let i = 0; i < cards.length; i++) {
      if (d.from === zone && cards[i]!.key === d.key) continue;
      if (seen === d.index) {
        at = i;
        break;
      }
      seen++;
    }
    out.splice(at, 0, <div class={cx('cell', `c-${d.size}`, 'cell-gap')} key=" gap" aria-hidden="true" />);
  }
  return <>{out}</>;
}

/** "Add a card", last in a grid while editing. */
export function AddCell({ where }: { where: Where }) {
  const E = edit.value;
  return arranging.value && E ? <E.AddCard where={where} /> : null;
}
