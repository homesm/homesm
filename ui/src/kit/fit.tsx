// A row of tabs or tools that never scrolls sideways: it measures itself and
// shows the parts that fit on one line, whole, in their order, and "More"
// with the others in a menu (menu.tsx, loaded when the button is first
// pointed at, focused or pressed). A part can be one that always shows, as
// the tab a person is on. The parts out of sight stay in the page to be
// measured, unseen by a pointer, the keyboard and a screen reader, so the row
// is right before it is first painted, in any language and at any text size.
import type { ComponentChildren, JSX } from 'preact';
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { t } from '../text/t';
import { Icon, type IconName } from './icons';
import { cx } from './kit';
import { lazyPart } from './lazy';

/** One line of the menu. */
export interface MenuLine {
  icon: IconName;
  text: string;
  /** Where it leads, or what it does. */
  href?: string;
  run?: () => void;
  /** For what is on or off: which. */
  on?: boolean;
  disabled?: boolean;
  /** The menu stays open, for what is pressed several times (Undo, Zoom in). */
  stay?: boolean;
}

export interface FitPart {
  id: string;
  /** How it stands in the row. */
  row: ComponentChildren;
  /** What it is behind "More": a line, or several for what stands together in the row. */
  more: MenuLine[];
  /** 2: always in the row; 1: before the others, which come in their order. */
  keep?: 1 | 2;
}

const loadMenu = () => import('./menu');
const Menu = lazyPart(() => loadMenu().then((m) => m.Menu));

/**
 * Which parts of these widths stand in `room` pixels, `gap` between two of them: all where they fit; else those with
 * `keep` 2, then those with 1 that fit, then the others in their order up to the first that does not fit, with room
 * left for a "More" of the width `more`.
 */
export function fitting(room: number, gap: number, more: number, parts: { w: number; keep?: number }[]): boolean[] {
  if (parts.reduce((x, p) => x + p.w + gap, -gap) <= room) return parts.map(() => true);
  const shown = parts.map((p) => p.keep === 2);
  let left = parts.reduce((x, p) => (p.keep === 2 ? x - p.w - gap : x), room - more);
  for (const keep of [1, 0]) {
    for (const [i, p] of parts.entries()) {
      if ((p.keep ?? 0) !== keep) continue;
      if (p.w + gap <= left) {
        shown[i] = true;
        left -= p.w + gap;
      } else if (!keep) break;
    }
  }
  return shown;
}

/**
 * How wide a row's box is and each of its parts, read before the first painting and again whenever one of them changes:
 * `room` is undefined while nothing is measured or the row is not displayed. `box` goes to the row as its ref, `part(id)` to each part.
 */
export function useWidths(ids: string[], on = true) {
  const box = useRef<HTMLDivElement>(null);
  const nodes = useRef(new Map<string, HTMLElement>());
  const [at, setAt] = useState<{ room?: number; of: Record<string, number> }>({ of: {} });
  useLayoutEffect(() => {
    const el = box.current;
    if (!on || !el || typeof ResizeObserver === 'undefined') return;
    const wide = (x: HTMLElement) => x.getBoundingClientRect().width;
    const read = () => {
      const now = { room: Math.floor(wide(el)), of: Object.fromEntries([...nodes.current].map(([id, x]) => [id, Math.ceil(wide(x))])) };
      setAt((was) => (JSON.stringify(was) === JSON.stringify(now) ? was : now));
    };
    read();
    const ro = new ResizeObserver(read);
    for (const x of [el, ...nodes.current.values()]) ro.observe(x);
    return () => ro.disconnect();
  }, [on, ids.join()]);
  const part = (id: string) => (x: HTMLElement | null) => void (x ? nodes.current.set(id, x) : nodes.current.delete(id));
  return { box, part, room: (on && at.room) || undefined, width: (id: string) => at.of[id] ?? 0 };
}

/** The button's own name among the row's parts. */
const MORE = '';

/**
 * The row. `list` is what the parts stand in (`role="tablist"` and its name): the button is no part of it. `button` is
 * the button's class, the look of the parts beside it. `all` shows every part on as many lines as they need, with no
 * button.
 */
export function FitRow({ parts, gap = 8, all, button, list }: { parts: FitPart[]; gap?: number; all?: boolean; button: string; list?: JSX.HTMLAttributes<HTMLDivElement> }) {
  const { box, part, room, width } = useWidths([...parts.map((p) => p.id), MORE], !all);
  const shown = room === undefined ? parts.map(() => true) : fitting(room, gap, width(MORE), parts.map((p) => ({ w: width(p.id), keep: p.keep })));
  const rest = parts.filter((_, i) => !shown[i]);
  const opener = useRef<HTMLButtonElement | null>(null);
  /** How far the menu's end stands from the row's: under the button. Null while it is closed. */
  const [open, setOpen] = useState<number | null>(null);
  useEffect(() => {
    if (!rest.length) setOpen(null);
  }, [!rest.length]);
  const press = () => {
    if (open !== null) return setOpen(null);
    const [row, at] = [box.current!, opener.current!].map((x) => x.getBoundingClientRect());
    setOpen(Math.max(0, document.documentElement.dir === 'rtl' ? at!.left - row!.left : row!.right - at!.right));
  };
  const own = part(MORE);
  return (
    <div class="fit" ref={box} style={{ gap: `${gap}px` }}>
      <div class="fit-parts" {...list} style={{ gap: `${gap}px` }}>
        {parts.map((p, i) => (
          <div class={cx('fit-part', !shown[i] && 'is-out', p.keep === 2 && 'is-kept')} role="presentation" ref={part(p.id)} key={p.id}>
            {p.row}
          </div>
        ))}
      </div>
      {!all && (
        <button
          type="button"
          class={cx('fit-more', button, !rest.length && 'is-out')}
          ref={(x) => {
            opener.current = x;
            own(x);
          }}
          aria-haspopup="menu"
          aria-expanded={open !== null}
          onPointerEnter={() => void loadMenu()}
          onFocus={() => void loadMenu()}
          onClick={press}
          onKeyDown={(e) => {
            if (e.key !== 'ArrowDown' || open !== null) return;
            e.preventDefault();
            press();
          }}
        >
          {t('nav.more')}
          <Icon name="down" size={16} />
        </button>
      )}
      {open !== null && rest.length > 0 && (
        <div class="fit-menu" style={{ '--fit-end': `${open}px` }}>
          <Menu
            lines={rest.flatMap((p) => p.more)}
            within={box}
            onClose={(back) => {
              setOpen(null);
              if (back) opener.current?.focus();
            }}
          />
        </div>
      )}
    </div>
  );
}
