// A wall panel's guard against burn-in (docs/development/ui.md, "Energy";
// Decision 19): while a panel shows the Energy page, its content moves by a
// few pixels every 10 minutes, through 8 places within 4 px of where it
// stands, so nothing leaves the screen's edge. The place follows the clock,
// so a page opened again goes on from where the 10 minutes stand rather than
// from the first. It is set from code (`transform`, which the content
// security policy allows, unlike a `<style>` block), with a 2 s ease, and with
// none for a person who asks for less motion: a shift every 10 minutes is no
// movement, so it stays then too. Only on a panel; it ends, the content back
// in its place, when the page is left.
import type { RefObject } from 'preact';
import { useEffect } from 'preact/hooks';
import { panel } from '../state/panel';

/** How often the content moves on. */
export const DRIFT_EVERY = 10 * 60_000;
/** The places it moves through, in px from where it stands: 8, none more than 4 px either way. */
export const DRIFT: readonly (readonly [number, number])[] = [
  [0, 0],
  [3, -2],
  [-1, 3],
  [4, 1],
  [-3, -4],
  [2, 4],
  [-4, 0],
  [1, -3],
];

/** The place at a moment: the one of the 10 minutes it falls in. */
export const driftAt = (at: number) => DRIFT[Math.floor(at / DRIFT_EVERY) % DRIFT.length]!;

/** Moves the element's content through the places while the page is shown on a wall panel. */
export function useDrift(ref: RefObject<HTMLElement>) {
  useEffect(() => {
    const el = ref.current;
    if (!el || !panel.value) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const place = (first: boolean) => {
      const [x, y] = driftAt(Date.now());
      const still = first || window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
      el.style.transition = still ? 'none' : 'transform 2s ease';
      el.style.transform = `translate(${x}px, ${y}px)`;
      // At the next 10 minutes of the clock.
      timer = setTimeout(() => place(false), DRIFT_EVERY - (Date.now() % DRIFT_EVERY));
    };
    place(true);
    return () => {
      clearTimeout(timer);
      el.style.transition = '';
      el.style.transform = '';
    };
  }, []);
}
