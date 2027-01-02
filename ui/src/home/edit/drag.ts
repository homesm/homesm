// Dragging while editing, by touch and by mouse: the press and the hold are
// the shared pointer helper's (kit/press.ts: about 350 ms for a finger, so
// that a scroll or a tap never starts a drag, a mouse by moving with its
// button down, the window scrolling near its top and bottom, Escape). The
// lifted card follows the pointer as a copy, the list under it opens a gap
// where it would go (`dragging` in editing.ts), and letting go puts it
// there. Lists are marked `data-zone` (a place's cards, a page's, the
// favourites, a page's tab, the badges) and their entries `data-key`.
// Escape, or a pointer the browser takes back, puts nothing anywhere.
// Earlier and Later in a card's sheet stay for keyboards and screen readers.
import { press } from '../../kit/press';
import { dragging } from '../editing';

export { draggedJustNow } from '../../kit/press';

export interface DragOpts {
  /** The entry lifted (a cell, a chip). */
  el: HTMLElement;
  /** Its list's zone, and its key there. */
  from: string;
  key: string;
  /** Its size, for the gap (a card's), or none. */
  size: string;
  /** Whether it may go into a list. */
  accepts: (zone: string) => boolean;
  /** Puts it there: a list and a place in it, counted without it. */
  drop: (zone: string, index: number) => void;
}

/** Where in a list the pointer is: before the first entry whose place is past it. */
function indexIn(zone: HTMLElement, x: number, y: number, key: string): number {
  const cells = [...zone.children].filter((c): c is HTMLElement => c instanceof HTMLElement && !!c.dataset.key && c.dataset.key !== key);
  for (let i = 0; i < cells.length; i++) {
    const r = cells[i]!.getBoundingClientRect();
    if (y < r.top) return i;
    if (y <= r.bottom && x < r.left + r.width / 2) return i;
  }
  return cells.length;
}

/** Starts watching a press on an entry: a drag once it is held or moved. */
export function startDrag(e: PointerEvent, o: DragOpts) {
  if (dragging.peek()) return;
  const x0 = e.clientX;
  const y0 = e.clientY;
  let ghost: HTMLElement | null = null;

  function hit(px: number, py: number) {
    const d = dragging.peek();
    if (!d) return;
    const zoneEl = document.elementFromPoint(px, py)?.closest<HTMLElement>('[data-zone]');
    const zone = zoneEl?.dataset.zone;
    if (!zoneEl || !zone || !o.accepts(zone)) {
      if (d.to !== null) dragging.value = { ...d, to: null };
      return;
    }
    const index = zoneEl.dataset.tab ? 0 : indexIn(zoneEl, px, py, o.key);
    if (d.to !== zone || d.index !== index) dragging.value = { ...d, to: zone, index };
  }

  press(e, {
    lift(px, py) {
      const r = o.el.getBoundingClientRect();
      ghost = o.el.cloneNode(true) as HTMLElement;
      ghost.classList.add('drag-ghost');
      ghost.removeAttribute('data-key');
      ghost.setAttribute('aria-hidden', 'true');
      ghost.inert = true;
      Object.assign(ghost.style, { left: `${r.left}px`, top: `${r.top}px`, width: `${r.width}px`, height: `${r.height}px` });
      document.body.append(ghost);
      dragging.value = { from: o.from, key: o.key, size: o.size, to: null, index: 0 };
      hit(px, py);
    },
    move(px, py) {
      if (ghost) ghost.style.transform = `translate(${px - x0}px, ${py - y0}px) scale(1.03)`;
      hit(px, py);
    },
    end(drop) {
      ghost?.remove();
      const d = dragging.peek();
      dragging.value = null;
      if (drop && d?.to) o.drop(d.to, d.index);
    },
  });
}
