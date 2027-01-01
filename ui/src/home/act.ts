// What a tap and a hold on a card do when the card says (ScreenCard.tap,
// hold): its own (a tile switches, another card opens what it shows), its
// device's page, a page of one's own, or a routine or a scene run, asking
// first when it commands a protected kind. A hold is about half a second;
// a finger that moves lets go of it, so a scroll never holds a card.
import { createContext } from 'preact';
import { useRef } from 'preact/hooks';
import { api } from '../api/client';
import type { CardAction } from '../api/types';
import { confirm } from '../kit/dialog';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { t } from '../text/t';

const LONG_PRESS = 550;

/** A long press does `open`; a normal tap is left to the click (check `fired`). */
export function useLongPress(open: () => void) {
  const timer = useRef<ReturnType<typeof setTimeout>>();
  const start = useRef<[number, number] | null>(null);
  const fired = useRef(false);
  const cancel = () => {
    clearTimeout(timer.current);
    start.current = null;
  };
  return {
    fired,
    handlers: {
      onPointerDown: (e: PointerEvent) => {
        if (e.button !== 0) return;
        fired.current = false;
        start.current = [e.clientX, e.clientY];
        timer.current = setTimeout(() => {
          fired.current = true;
          navigator.vibrate?.(10);
          open();
        }, LONG_PRESS);
      },
      onPointerMove: (e: PointerEvent) => {
        const s = start.current;
        if (s && Math.hypot(e.clientX - s[0], e.clientY - s[1]) > 10) cancel();
      },
      onPointerUp: cancel,
      onPointerCancel: cancel,
      onPointerLeave: cancel,
      onContextMenu: (e: Event) => e.preventDefault(),
    },
  };
}

/** Runs a routine or a scene from a card, asking first when it commands a protected kind. */
export async function runFrom(a: CardAction) {
  const type = a.routine ? 'routines' : 'scenes';
  const id = a.routine ?? a.scene;
  if (!id) return;
  try {
    const e = await api.automationOne(type, id);
    const name = e.document.name;
    if (e.state.protected && !(await confirm({ title: t('cards.run_protected', { name }), yes: t('cards.run') }))) return;
    await api.run(type, id);
    toast({ tone: 'ok', text: t('act.started', { name }) });
  } catch (err) {
    toast({ tone: 'warn', text: t('outcome.failed'), detail: errorText(err) });
  }
}

/** Does what a tap or a hold says: `own` is the card's own, `open` the address of its device's (or room's) page. */
export function act(a: CardAction | undefined, own: () => void, go: (to: string) => void, open?: string) {
  if (!a || a.action === 'switch') own();
  else if (a.action === 'open') {
    if (open) go(open);
    else own();
  } else if (a.action === 'page') go(`/page/${a.page ?? ''}`);
  else void runFrom(a);
}

/** A card's tap and hold for the frame of a card that is not a tile, with its device's or room's page. */
export const ActsOf = createContext<{ tap?: CardAction; hold?: CardAction; open?: string }>({});
