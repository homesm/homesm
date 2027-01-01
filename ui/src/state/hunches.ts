// The home's hunches, rules suggested from its habits (home/Hunches.tsx):
// from the topic `hunches`, the whole object each time, for a person who may
// configure the home. A rule made from one waits here for the editor.
import { signal } from '@preact/signals';
import { api } from '../api/client';
import type { Hunch, Hunches } from '../api/types';
import { onTopic, useTopics } from './live';
import { may } from './system';

export const hunches = signal<Hunches | null>(null);

onTopic('hunches', (m) => {
  if (m.data && typeof m.data === 'object') hunches.value = m.data as Hunches;
});

/** The hunches shown, while the component is shown; none for a person who may not configure the home. */
export function useHunches(): Hunch[] {
  const ok = may('configure');
  useTopics(ok && 'hunches');
  return ok && hunches.value?.on ? hunches.value.hunches : [];
}

/** A rule made from a hunch, for the rule editor to open ready to save. */
export const fromHunch = signal<{ id: string; doc: Record<string, unknown> } | null>(null);

/** Not now, never, or a rule was made of it: it is not shown again. */
export async function answerHunch(id: string, answer: 'not_now' | 'never' | 'made') {
  await api.answerHunch(id, answer);
  const h = hunches.peek();
  if (h) hunches.value = { ...h, hunches: h.hunches.filter((x) => x.id !== id) };
}
