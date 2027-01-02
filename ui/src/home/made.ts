// What others made that is here: the cards (docs/contracts/cards.md) and the
// pages (docs/contracts/pages.md). Each is read once when the first is shown
// or offered, and again when the core says that they changed (the topic
// `screens`, with the owner `cards` or `pages`).
import { signal, type Signal } from '@preact/signals';
import { useEffect } from 'preact/hooks';
import type { MadeCard, SharedPage } from '../api/types';
import { api } from '../api/client';
import { onTopic, useTopics } from '../state/live';

interface Kept<T> {
  /** Those that are here; null until they have been read. */
  list: Signal<T[] | null>;
  load: (again?: boolean) => Promise<void>;
  /** Those that are here, read and followed while the component is shown. */
  use: () => T[] | null;
}

function kept<T>(owner: string, read: () => Promise<T[]>): Kept<T> {
  const list = signal<T[] | null>(null);
  let reading: Promise<void> | undefined;
  const load = (again = false): Promise<void> => {
    if (!again && (reading || list.peek())) return reading ?? Promise.resolve();
    return (reading = read()
      .then(
        (l) => void (list.value = l),
        () => undefined,
      )
      .finally(() => (reading = undefined)));
  };
  onTopic('screens', (m) => {
    if ((m.data as { owner?: string } | null)?.owner === owner && list.peek()) void load(true);
  });
  return {
    list,
    load,
    use: () => {
      useTopics('screens');
      useEffect(() => void load(), []);
      return list.value;
    },
  };
}

export const { list: madeCards, load: loadMadeCards, use: useMadeCards } = kept<MadeCard>('cards', () => api.madeCards());
export const { list: sharedPages, load: loadSharedPages, use: useSharedPages } = kept<SharedPage>('pages', () => api.sharedPages());
