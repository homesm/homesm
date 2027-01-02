// "More options" in the home screen's editor: the switch in the edit bar,
// the person's own choice kept on the hub with their menu (state/menu.ts),
// so that it follows them to every browser. The parts it adds (more.tsx)
// are a chunk of their own, loaded when the switch is on.
import { signal } from '@preact/signals';
import { errorText } from '../../state/errors';
import { moreOptions, setChoice } from '../../state/menu';
import { toast } from '../../state/toasts';

/** The "More options" chunk, once loaded. */
export const more = signal<typeof import('./more') | null>(null);

let loading: Promise<void> | null = null;
export function loadMore(): Promise<void> {
  loading ??= import('./more').then(
    (m) => {
      more.value = m;
    },
    (e: unknown) => {
      loading = null;
      throw e;
    },
  );
  return loading;
}

/** Screens for others and for panels, and ready-made pages (reach.tsx): an administrator's, loaded with more options. */
export const reach = signal<typeof import('./reach') | null>(null);

let reaching: Promise<void> | null = null;
export function loadReach(): Promise<void> {
  reaching ??= import('./reach').then(
    (m) => {
      reach.value = m;
    },
    (e: unknown) => {
      reaching = null;
      throw e;
    },
  );
  return reaching;
}

/** Turns "More options" on or off for the person; on, its parts are loaded. */
export async function setMore(on: boolean) {
  try {
    if (on) await loadMore();
    if (moreOptions.peek() !== on) await setChoice({ more_options: on });
  } catch (e) {
    toast({ tone: 'warn', text: errorText(e) });
  }
}
