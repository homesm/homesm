// A card's rows: at least as many as its size shows, and more in the room a
// taller neighbour leaves the card, with "n more" for the rest
// (docs/development/ui.md, "Rows of a card"). The card's own height is of the
// first rows and that line alone: the further rows are in a box that takes the
// room left and adds nothing to the card's height, so the grid gives the room
// and the rows follow it, before the page is painted.
import type { ComponentChildren, VNode } from 'preact';
import { useLayoutEffect, useRef, useState } from 'preact/hooks';
import { cx } from '../../kit/kit';

/** The most rows a card shows, whatever its room. */
export const MOST = 20;
/** No row is lower than this: how many are drawn to be measured. */
const LEAST = 20;

const padding = (css: CSSStyleDeclaration) => (parseFloat(css.paddingBlockStart) || 0) + (parseFloat(css.paddingBlockEnd) || 0);

/** How many of the next rows, by their heights, fit into `room`, with a line of `line` px after them while some are left over. */
export function rowsIn(room: number, heights: number[], gap: number, line: number, over: boolean): number {
  let used = 0;
  let n = 0;
  for (const [i, h] of heights.entries()) {
    used += (i ? gap : 0) + h;
    const last = i === heights.length - 1 && !over;
    if (used + (last ? 0 : gap + line) <= room) n = i + 1;
  }
  return n;
}

export function Rows<T>({ items, base, most = MOST, draw, more, lead, only, class: cls }: {
  items: T[];
  /** How many its size shows at least. */
  base: number;
  /** How many it may show: the number the card names. */
  most?: number;
  draw: (item: T) => VNode;
  /** What stands for those left over; nothing where they are not counted. */
  more?: (left: number) => ComponentChildren;
  /** Rows before the first, always shown. */
  lead?: ComponentChildren;
  /** The first rows alone, whatever the room (a small card). */
  only?: boolean;
  class?: string;
}) {
  const box = useRef<HTMLUListElement>(null);
  const [room, setRoom] = useState(0);
  const [fits, setFits] = useState(0);
  const rest = items.slice(base, Math.max(base, most));
  const further = !only && items.length > base && (rest.length > 0 || !!more);
  const over = items.length > base + rest.length;
  const drawn = rest.slice(0, Math.floor(room / LEAST));
  const n = Math.min(fits, drawn.length);
  const left = items.length - base - n;
  useLayoutEffect(() => {
    const el = box.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const read = () => setRoom(el.clientHeight - padding(getComputedStyle(el)));
    read();
    const o = new ResizeObserver(read);
    o.observe(el);
    return () => o.disconnect();
  }, [further]);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el || !room) return;
    const css = getComputedStyle(el);
    const gap = parseFloat(css.rowGap) || 0;
    const rows = [...el.children].filter((x) => !x.classList.contains('card-more')) as HTMLElement[];
    const heights = rows.map((x) => x.offsetHeight);
    // The box is never lower than the line "n more" (cards.css).
    const line = more ? (parseFloat(css.minBlockSize) || 0) - padding(css) : 0;
    setFits(rowsIn(room, heights, gap, line, over || drawn.length < rest.length));
    // With all of them shown, the box is no higher than they are: what follows the rows in the card stands right under them.
    const all = !over && drawn.length === rest.length && heights.length > 0;
    el.style.maxBlockSize = all ? `${heights.reduce((a, b) => a + b + gap, 0) - gap + padding(css)}px` : '';
  });
  return (
    <>
      {(!!lead || base > 0) && (
        <ul class={cx('card-body card-items', cls)}>
          {lead}
          {items.slice(0, base).map(draw)}
        </ul>
      )}
      {further && (
        <ul class={cx('card-body card-items card-further', !!more && 'has-more', cls)} ref={box}>
          {[
            ...drawn.slice(0, n).map(draw),
            // The rows after this one are drawn to be measured, and not shown (cards.css).
            <li class="card-more small muted" key="more" hidden={!more || !left}>
              {left > 0 && more?.(left)}
            </li>,
            ...drawn.slice(n).map(draw),
          ]}
        </ul>
      )}
    </>
  );
}
