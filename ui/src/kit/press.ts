// Pressing and holding to drag, by touch and by mouse, on pointer events (no
// library), shared by the home screen's editor (home/edit/drag.ts) and the
// Calendar tab's events: a finger picks something up by holding it (about
// 350 ms, so that a scroll or a tap never starts a drag; moving further
// than the slop first is a scroll), a mouse by moving with its button down.
// While lifted, what scrolls (the window, or an element) scrolls near its
// edges; letting go drops, Escape or a pointer the browser takes back
// cancels. A click right after a drop opens nothing (`draggedJustNow`).
// Keyboards and screen readers have other ways in each place that uses it.

/** How long a finger holds to pick something up, in ms. */
export const HOLD_MS = 350;
/** How far a finger may move while holding, in px; further is a scroll. */
export const SLOP = 8;
/** How far a mouse moves with its button down to start dragging, in px. */
export const MOUSE = 4;
/** How near the edges of what scrolls the pointer scrolls it, in px. */
export const EDGE = 72;

let ended = 0;
/** Whether a drag ended just now: the click that follows letting go opens nothing. */
export const draggedJustNow = () => Date.now() - ended < 400;

export interface PressOpts {
  /** Picked up, at the pointer. */
  lift: (x: number, y: number) => void;
  /** The pointer moved while lifted (and after an edge scrolled). */
  move: (x: number, y: number) => void;
  /** Let go (`drop`), or cancelled. Called only once lifted. */
  end: (drop: boolean) => void;
  /** What scrolls near its edges: the window when left out. */
  scroller?: HTMLElement | null;
  /** Lifted at once, for a mouse and a finger alike (a resize handle). */
  now?: boolean;
}

/** Starts watching a press: a drag once it is held or moved. */
export function press(e: PointerEvent, o: PressOpts) {
  if (e.button !== 0) return;
  const x0 = e.clientX;
  const y0 = e.clientY;
  const touch = e.pointerType !== 'mouse';
  let px = x0;
  let py = y0;
  let lifted = false;
  let raf = 0;
  const timer = touch && !o.now ? window.setTimeout(lift, HOLD_MS) : 0;

  function lift() {
    lifted = true;
    navigator.vibrate?.(12);
    o.lift(px, py);
    raf = requestAnimationFrame(edge);
  }

  function edge() {
    const box = o.scroller?.getBoundingClientRect();
    const top = box ? box.top : 0;
    const bottom = box ? box.bottom : innerHeight;
    const v = py < top + EDGE ? py - (top + EDGE) : py > bottom - EDGE ? py - (bottom - EDGE) : 0;
    if (v) {
      if (o.scroller) o.scroller.scrollBy(0, v / 4);
      else scrollBy(0, v / 4);
      o.move(px, py);
    }
    raf = requestAnimationFrame(edge);
  }

  function move(ev: PointerEvent) {
    if (ev.pointerId !== e.pointerId) return;
    px = ev.clientX;
    py = ev.clientY;
    if (!lifted) {
      const d = Math.hypot(px - x0, py - y0);
      if (touch && d > SLOP) end(false);
      else if (!touch && d > MOUSE) lift();
      return;
    }
    o.move(px, py);
  }
  // Once lifted, a finger drags what it holds and not the page.
  const hold = (ev: TouchEvent) => {
    if (lifted && ev.cancelable) ev.preventDefault();
  };
  const menu = (ev: Event) => ev.preventDefault();
  const up = (ev: PointerEvent) => ev.pointerId === e.pointerId && end(lifted);
  const cancel = (ev: PointerEvent) => ev.pointerId === e.pointerId && end(false);
  const key = (ev: KeyboardEvent) => ev.key === 'Escape' && end(false);

  function end(drop: boolean) {
    clearTimeout(timer);
    cancelAnimationFrame(raf);
    removeEventListener('pointermove', move);
    removeEventListener('pointerup', up);
    removeEventListener('pointercancel', cancel);
    removeEventListener('keydown', key);
    removeEventListener('contextmenu', menu);
    document.removeEventListener('touchmove', hold);
    if (!lifted) return;
    ended = Date.now();
    o.end(drop);
  }

  addEventListener('pointermove', move);
  addEventListener('pointerup', up);
  addEventListener('pointercancel', cancel);
  addEventListener('keydown', key);
  if (touch) addEventListener('contextmenu', menu);
  document.addEventListener('touchmove', hold, { passive: false });
  if (o.now) lift();
}
