// Short messages at the bottom of the screen: an outcome, a saved change with
// "Undo", a notification with its buttons. At most four at once.
import { signal } from '@preact/signals';

export interface ToastAction {
  label: string;
  run: () => unknown;
}

export interface Toast {
  id: number;
  text: string;
  detail?: string;
  tone?: 'ok' | 'warn' | 'danger' | 'info';
  actions?: ToastAction[];
  /** Milliseconds; 0 stays until closed. */
  ttl?: number;
  /** A new toast with the same key takes this one's place. */
  key?: string;
}

export const toasts = signal<Toast[]>([]);
let next = 1;
const timers = new Map<number, ReturnType<typeof setTimeout>>();

/** How long "Undo" is offered after a change. */
const UNDO_TTL = 8000;
/** A change waits this long for the page's own confirmation to carry its "Undo". */
const UNDO_WAIT = 400;
let offer: { action: ToastAction; own: () => Omit<Toast, 'id'>; timer: ReturnType<typeof setTimeout> } | null = null;

export function toast(t: Omit<Toast, 'id'>): number {
  const id = next++;
  const item: Toast = { ttl: 4500, ...t, id };
  if (offer && item.tone === 'ok' && !item.actions?.length) {
    clearTimeout(offer.timer);
    item.actions = [offer.action];
    item.ttl = UNDO_TTL;
    item.key = 'undo';
    offer = null;
  }
  const keep = toasts.peek().filter((x) => {
    if (!item.key || x.key !== item.key) return true;
    clearTimeout(timers.get(x.id));
    timers.delete(x.id);
    return false;
  });
  toasts.value = [...keep.slice(-3), item];
  if (item.ttl) timers.set(id, setTimeout(() => closeToast(id), item.ttl));
  return id;
}

export function closeToast(id: number) {
  clearTimeout(timers.get(id));
  timers.delete(id);
  toasts.value = toasts.peek().filter((t) => t.id !== id);
}

/**
 * Offers "Undo" for a change just made: on the page's own confirming toast
 * when it shows one at once, or else on a toast of its own.
 */
export function offerUndo(action: ToastAction, own: () => Omit<Toast, 'id'>) {
  if (offer) clearTimeout(offer.timer);
  const mine = {
    action,
    own,
    timer: setTimeout(() => {
      if (offer !== mine) return;
      offer = null;
      toast({ ...own(), actions: [action], ttl: UNDO_TTL, key: 'undo' });
    }, UNDO_WAIT),
  };
  offer = mine;
}
