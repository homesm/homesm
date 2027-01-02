// The menu behind a row's "More" (fit.tsx), loaded when it is first needed:
// a line for each part the row has no room for, with its words. The first
// line has the focus as it opens; the arrow keys move between the lines, Home
// and End to the first and the last, Escape closes and gives the focus back,
// Tab goes on from the button, and a press anywhere else closes.
import type { RefObject } from 'preact';
import { useEffect, useLayoutEffect, useRef } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { t } from '../text/t';
import type { MenuLine } from './fit';
import { Icon } from './icons';
import { cx } from './kit';
import './menu.css';

/** `within` is the row with its button, where a press does not close; `onClose` hears whether the focus goes back to the button. */
export function Menu({ lines, within, onClose }: { lines: MenuLine[]; within: RefObject<HTMLElement>; onClose: (back: boolean) => void }) {
  const refs = useRef<(HTMLElement | null)[]>([]);
  useLayoutEffect(() => refs.current[0]?.focus(), []);
  useEffect(() => {
    const away = (e: Event) => !within.current?.contains(e.target as Node) && onClose(false);
    document.addEventListener('pointerdown', away, true);
    return () => document.removeEventListener('pointerdown', away, true);
  }, []);
  const key = (e: KeyboardEvent, i: number) => {
    const n = lines.length;
    const to = e.key === 'ArrowDown' ? (i + 1) % n : e.key === 'ArrowUp' ? (i - 1 + n) % n : e.key === 'Home' ? 0 : e.key === 'End' ? n - 1 : -1;
    if (e.key === 'Tab') return onClose(true);
    if (to < 0 && e.key !== 'Escape') return;
    e.preventDefault();
    e.stopPropagation();
    if (to < 0) onClose(true);
    else refs.current[to]?.focus();
  };
  return (
    // The wheel moves the menu, not what lies under it.
    <div class="menu" role="menu" aria-label={t('nav.more')} onWheel={(e) => e.stopPropagation()}>
      {lines.map((x, i) => {
        const line = {
          class: cx('menu-line', x.on && 'is-on'),
          tabIndex: -1,
          ref: (el: HTMLElement | null) => void (refs.current[i] = el),
          onKeyDown: (e: KeyboardEvent) => key(e, i),
        };
        const words = (
          <>
            <Icon name={x.icon} size={18} />
            <span class="menu-text">{x.text}</span>
            {x.on && <Icon name="check" size={16} />}
          </>
        );
        return x.href ? (
          <Link href={x.href} asChild key={i} onClick={() => onClose(false)}>
            <a {...line} role="menuitem">
              {words}
            </a>
          </Link>
        ) : (
          <button
            {...line}
            type="button"
            role={x.on === undefined ? 'menuitem' : 'menuitemcheckbox'}
            aria-checked={x.on}
            aria-disabled={x.disabled}
            key={i}
            onClick={() => {
              if (x.disabled) return;
              if (!x.stay) onClose(true);
              x.run?.();
            }}
          >
            {words}
          </button>
        );
      })}
    </div>
  );
}
