// Editing the home screen: whether it is on, and which card's sheet or which
// gallery of cards to add is open. The sheets, the gallery and the tools are
// a chunk of their own (home/edit/Edit.tsx), loaded when editing starts, so
// the first load carries only this.
import { signal } from '@preact/signals';
import type * as EditChunk from './edit/Edit';
import { whenUndone } from '../state/undo';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import type { Where } from './cards';
import { arranging, loadScreen } from './screen';

/** The edit chunk, once loaded. */
export const edit = signal<typeof EditChunk | null>(null);
/** The card whose sheet is open, by its key where it is. */
export const sheet = signal<{ where: Where; key: string } | null>(null);
/** The gallery of cards to add, open for a place or a page. */
export const gallery = signal<Where | null>(null);

/**
 * A card being dragged (home/edit/drag.ts): from where, and where it would
 * go now (a list and a place in it, without the card itself), so that the
 * lists open a gap there. `to` is null over somewhere it cannot go.
 */
export const dragging = signal<{ from: string; key: string; size: string; to: string | null; index: number } | null>(null);

/** A list's name for dragging: `place:<id>`, `page:<id>`, `favourites`. */
export const zoneOf = (w: Where) => (w.place ? `place:${w.place}` : w.page ? `page:${w.page}` : 'favourites');

let loading: Promise<void> | null = null;
export function loadEdit(): Promise<void> {
  loading ??= import('./edit/Edit').then(
    (m) => {
      edit.value = m;
    },
    (e: unknown) => {
      loading = null;
      throw e;
    },
  );
  return loading;
}

/** Turns editing on once its chunk is in. */
export async function startEditing() {
  try {
    await loadEdit();
    arranging.value = true;
  } catch {
    toast({ tone: 'warn', text: t('app.load_failed') });
  }
}

// An undone change to a home screen is read again, wherever it was undone.
whenUndone((c) => {
  if (c.subject.kind === 'screen') void loadScreen();
});
