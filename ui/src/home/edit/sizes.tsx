// Sizes in a card's sheet: only the sizes that draw its type differently,
// each as a small picture of the grid; and how many hours, days or items a
// forecast or a list has room for at its size, with the size that has room
// for more. A forecast's room comes from the width its card really has in
// the grid behind the sheet, counted as cards.css leaves out the slots past
// that width; a list's from its height, which the size sets.
import type { JSX } from 'preact';
import { isSolarForecast, slotParts } from '../../controls/weather';
import { Button, cx } from '../../kit/kit';
import { t } from '../../text/t';
import { SIZES, type Card, type CardOf, type CardSize } from '../cards';
import { LIST_FIT } from '../cards/more';
import { madeCards } from '../made';
import { deviceById, type TileSpec } from '../model';

/**
 * The sizes that draw a card's type differently. Every type is also drawn
 * bigger at a bigger size; only what changes besides counts:
 * - a device's tile names its values one under the other on a large or a
 *   whole-width card; a weather or solar forecast shown as a tile is the
 *   same at every size (shown as a forecast it has the four);
 * - a room's lines and a group's slider come on a wide card;
 * - a graph is taller on a large or a whole-width card, and as long as its
 *   card is wide;
 * - a gauge's arc stands beside its words on a wide card and grows on a
 *   large one;
 * - a forecast shows as many hours or days as its width holds, two rows on
 *   a large card; a solar forecast's today and tomorrow come on a wide card;
 * - a player's volume and a thermostat's modes come on a wide card, a large
 *   thermostat has a big setpoint;
 * - a list shows 1, 3 or 7 items, or every one at the whole width;
 * - a button has one size, and a heading or a note the whole width;
 * - an energy card adds today's figures on a wide card and the last 24
 *   hours on a large one, longer at the whole width;
 * - a clock adds the day's whole name from wide and grows on a large card;
 *   with places beside the first, it shows two on a small card, four beside
 *   it on a wide one, more under it on a large one, and fills the whole width;
 * - what happened shows 1, 3 or 7 entries, or 10 at the whole width.
 */
export function sizesFor(card: Card, spec?: TileSpec): CardSize[] {
  switch (card.type) {
    case 'device':
      return spec?.kind === 'weather' || spec?.kind === 'solar' ? ['small'] : SIZES;
    case 'room':
    case 'group':
    case 'media':
      return ['small', 'wide'];
    case 'gauge':
    case 'thermostat':
      return ['small', 'wide', 'large'];
    case 'forecast': {
      const d = card.device ? deviceById.value.get(card.device) : undefined;
      return d && isSolarForecast(d) ? ['small', 'wide'] : SIZES;
    }
    case 'button':
      return ['small'];
    case 'text':
      return ['full'];
    case 'radar':
    case 'map':
      // A map needs room.
      return ['wide', 'large', 'full'];
    case 'plan':
      // Its lamps need room to be touched.
      return ['large', 'full'];
    case 'web':
      // A page needs room.
      return ['wide', 'large', 'full'];
    case 'picture':
      // So do the things on a picture, to be touched.
      return ['large', 'full'];
    case 'marketplace':
      return madeCards.value?.find((c) => c.item === card.options.item)?.document.sizes ?? [];
    case 'chat':
      // A conversation is never small.
      return ['wide', 'large', 'full'];
    case 'clock':
      // Places beside the first fill the whole width too.
      return (card.options?.zones?.length ?? 0) > 1 ? SIZES : ['small', 'wide', 'large'];
    default:
      return SIZES;
  }
}

/** A size as a small picture: the card's cells in a grid of four by two. */
export function SizePicture({ size }: { size: CardSize }) {
  const on: Record<CardSize, [number, number][]> = {
    small: [[0, 0]],
    wide: [[0, 0], [1, 0]],
    large: [[0, 0], [1, 0], [0, 1], [1, 1]],
    full: [[0, 0], [1, 0], [2, 0], [3, 0]],
  };
  const cells: JSX.Element[] = [];
  for (let y = 0; y < 2; y++)
    for (let x = 0; x < 4; x++) {
      const lit = on[size].some(([a, b]) => a === x && b === y);
      cells.push(<rect key={`${x}${y}`} x={1 + x * 12} y={1 + y * 12} width="10" height="10" rx="2" class={lit ? 'size-on' : 'size-off'} />);
    }
  return (
    <svg viewBox="0 0 49 25" width="56" height="29" aria-hidden="true">
      {cells}
    </svg>
  );
}

export function SizePicker({ sizes, value, onPick }: { sizes: CardSize[]; value: CardSize; onPick: (s: CardSize) => void }) {
  return (
    <div class="size-pick" role="radiogroup" aria-label={t('edit.size')}>
      {sizes.map((s) => (
        <button type="button" role="radio" aria-checked={s === value} class={cx('size-opt', s === value && 'is-on')} key={s} onClick={() => onPick(s)}>
          <SizePicture size={s} />
          <span>{t(`edit.size_${s}`)}</span>
        </button>
      ))}
    </div>
  );
}

/** A forecast's slots as cards.css lays them out: at least 50 px, 4 px apart, in a strip 18 px narrower than its card. */
const SLOT = { min: 50, gap: 4, inset: 18 };
/** The most a forecast card draws (the contract's `count`). */
const MAX_SLOTS = 12;

/** How wide a card of each size is in the grid on the screen (the room's or the page's, behind the sheet). */
function widths(): Record<CardSize, number> {
  const grids = [...document.querySelectorAll<HTMLElement>('.tiles.cards')];
  const grid = grids.find((g) => !g.closest('dialog')) ?? grids[0];
  const cs = grid ? getComputedStyle(grid) : undefined;
  const cols = (cs?.gridTemplateColumns ?? '').split(' ').map(parseFloat).filter((x) => Number.isFinite(x) && x > 0);
  const col = cols[0] ?? 160;
  const gap = parseFloat(cs?.columnGap ?? '') || 12;
  const two = cols.length > 1 ? 2 * col + gap : col;
  return { small: col, wide: two, large: two, full: grid?.clientWidth || two };
}

/** How many hours or days a forecast card has room for at each size, no more than the forecast has. */
export function forecastRoom(card: CardOf<'forecast'>): (s: CardSize) => number {
  const d = card.device ? deviceById.value.get(card.device) : undefined;
  const has = d ? slotParts(d, card.options?.view ?? 'hours').length : MAX_SLOTS;
  const w = widths();
  return (s) => {
    const row = Math.max(1, Math.floor((w[s] - SLOT.inset + SLOT.gap) / (SLOT.min + SLOT.gap)));
    return Math.min(MAX_SLOTS, has, row * (s === 'large' ? 2 : 1));
  };
}

/** How many items a list card has room for at each size. */
export const listRoom = (s: CardSize) => LIST_FIT[s];

/**
 * How many a card has room for at its size, when it shows as many as fit or
 * fewer than asked for; with the size that has room for more (the first
 * with room for what is asked, else the one with the most).
 */
export function FitHint({ room, sizes, size, want, say, onSize }: { room: (s: CardSize) => number; sizes: CardSize[]; size: CardSize; want?: number; say: (count: number) => string; onSize: (s: CardSize) => void }) {
  const n = room(size);
  if (want !== undefined && want <= n) return null;
  const more = sizes.filter((s) => s !== size && room(s) > n);
  const to = want === undefined ? more[0] : (more.find((s) => room(s) >= want) ?? [...more].sort((a, b) => room(b) - room(a))[0]);
  return (
    <div class="fit-hint">
      <p class={cx('small', want === undefined ? 'muted' : 'fit-short')}>{say(n)}</p>
      {to && (
        <Button size="sm" variant="quiet" onClick={() => onSize(to)}>
          {t(`edit.to_${to as 'wide' | 'large' | 'full'}`)}
        </Button>
      )}
    </div>
  );
}
