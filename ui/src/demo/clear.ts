// Keeps the tour's small card off what is used: it stands above every control of the page that stays where it is
// while the page moves (a conversation's field with Send, a bar with Save). What moves with the page can be moved
// clear, since the page keeps the card's height free at its end (tour.css).

export interface Box {
  top: number;
  bottom: number;
  left: number;
  right: number;
}

/** Room between the card and what it stands above, in pixels. */
const GAP = 8;
/** How often the page is looked at again while it changes, in milliseconds. */
const AGAIN = 200;

/** How far above its place the card stands so that it lies over none of the boxes. */
export function lift(card: Box, stay: Box[]): number {
  let up = 0;
  // Each round goes above one more of them, so there are at most as many.
  for (let i = 0; i <= stay.length; i++) {
    const hit = stay.filter((b) => b.right > card.left && b.left < card.right && b.bottom > card.top - up && b.top < card.bottom - up);
    if (!hit.length) return up;
    up = Math.ceil(card.bottom - Math.min(...hit.map((b) => b.top))) + GAP;
  }
  return up;
}

/** Whether something keeps its place while the page moves. */
function stays(el: Element): boolean {
  for (let p: Element | null = el; p && p !== document.body; p = p.parentElement) {
    const s = getComputedStyle(p);
    if (s.position === 'sticky' || s.position === 'fixed') return true;
    if (/auto|scroll/.test(s.overflowY) && p.scrollHeight > p.clientHeight + 1) return false;
  }
  return false;
}

/** Keeps the card clear while it shows; the answer ends it. */
export function keepClear(card: HTMLElement): () => void {
  if (typeof MutationObserver === 'undefined') return () => undefined;
  let up = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const look = () => {
    timer = undefined;
    const r = card.getBoundingClientRect();
    const place = { top: r.top + up, bottom: r.bottom + up, left: r.left, right: r.right };
    const boxes: Box[] = [];
    for (const el of document.querySelectorAll('.main :is(button, a[href], input, textarea, [contenteditable], select)')) {
      const b = el.getBoundingClientRect();
      if (b.height && b.right > place.left && b.left < place.right && b.bottom > 0 && b.top < place.bottom && stays(el)) boxes.push(b);
    }
    // Never above the middle of the window: there it would lie over the page itself.
    const next = Math.min(lift(place, boxes), Math.max(0, place.bottom - innerHeight / 2));
    if (next === up) return;
    up = next;
    card.style.setProperty('--tour-up', `${up}px`);
  };
  const soon = () => (timer ??= setTimeout(look, AGAIN));
  look();
  const page = new MutationObserver(soon);
  page.observe(document.body, { childList: true, subtree: true });
  const size = new ResizeObserver(soon);
  size.observe(card);
  addEventListener('resize', soon);
  addEventListener('scroll', soon, { passive: true });
  return () => {
    clearTimeout(timer);
    page.disconnect();
    size.disconnect();
    removeEventListener('resize', soon);
    removeEventListener('scroll', soon);
  };
}
