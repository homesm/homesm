// The people of to-do lists and chores: who an item is for, as avatars;
// the shares of an item for several people, each ticked off with its
// person's avatar; "Who did it?" on a wall panel, with the household's
// avatars; and the short celebration when someone's chores for the day are
// done (still for those who ask for less motion, with words that a screen
// reader says).
import { signal } from '@preact/signals';
import { useEffect } from 'preact/hooks';
import type { Person } from '../../api/types';
import { Avatar } from '../../kit/avatar';
import { Dialog } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Button, cx } from '../../kit/kit';
import { panel } from '../../state/panel';
import { loadPeople, people } from '../../state/system';
import { t } from '../../text/t';
import type { Item } from '../api';
import { choresOf } from './words';

/** The people of the home, read once. */
export function usePeople(): Person[] {
  useEffect(() => void loadPeople(), []);
  return people.value ?? [];
}

export const personName = (id: string) => people.value?.find((p) => p.id === id)?.name ?? t('cause.someone');

/** Whether this browser is a wall panel: a tick asks who did it. */
export const onPanel = () => !!panel.value;

/** The Important sign: a flag, besides its colour. */
export function Flag({ size = 16 }: { size?: number }) {
  return (
    <svg class="todo-flag" viewBox="0 0 24 24" width={size} height={size} fill="currentColor" stroke="currentColor" stroke-width="2" stroke-linejoin="round" aria-hidden="true">
      <path d="M5 21V4" fill="none" stroke-linecap="round" />
      <path d="M5 4h12l-2.5 4L17 12H5z" />
    </svg>
  );
}

/** A person as a small avatar, their name for a screen reader and on hover. */
export function PersonMark({ id, size = 'sm', label, faded }: { id: string; size?: 'sm' | 'md' | 'lg'; label?: string; faded?: boolean }) {
  const name = personName(id);
  return (
    <span class="todo-person" title={label ?? name}>
      <Avatar id={id} name={name} size={size} status={false} faded={faded} />
      <span class="visually-hidden">{label ?? name}</span>
    </span>
  );
}

/** The shares of an item for several people: each person's avatar, ticked off or not, a button for those who may. */
export function Shares({ it, control, onShare, big }: { it: Item; control: boolean; onShare: (person: string, done: boolean) => void; big?: boolean }) {
  return (
    <span class={cx('todo-shares', big && 'is-big')}>
      {(it.for ?? []).map((p) => {
        const done = it.done || !!it.shares?.some((s) => s.person === p);
        const label = done ? t('todo.share_done', { who: personName(p) }) : t('todo.tick_share', { who: personName(p) });
        return (
          <button type="button" class={cx('todo-share', done && 'is-done')} key={p} disabled={!control} aria-pressed={done} aria-label={label} title={label} onClick={() => onShare(p, !done)}>
            <Avatar id={p} name={personName(p)} size={big ? 'md' : 'sm'} status={false} />
            {done && (
              <span class="todo-share-tick" aria-hidden="true">
                <Icon name="check" size={big ? 14 : 12} />
              </span>
            )}
          </button>
        );
      })}
    </span>
  );
}

/** "Who did it?": the people it is for first, then the rest of the household; or nobody in particular. */
export function WhoDialog({ it, onPick, onClose }: { it: Item; onPick: (person: string | undefined) => void; onClose: () => void }) {
  const all = usePeople();
  const first = it.for ?? [];
  const order = [...all.filter((p) => first.includes(p.id)), ...all.filter((p) => !first.includes(p.id))];
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('todo.who_did_it')}
      description={t('todo.who_did_it_text', { text: it.text })}
      footer={
        <Button
          onClick={() => {
            onPick(undefined);
            onClose();
          }}
        >
          {t('todo.someone_else')}
        </Button>
      }
    >
      <div class="todo-who-grid">
        {order.map((p) => (
          <button
            type="button"
            class="todo-who"
            key={p.id}
            onClick={() => {
              onPick(p.id);
              onClose();
            }}
          >
            <Avatar id={p.id} name={p.name} colour={p.colour} size="lg" status={false} />
            <span>{p.name}</span>
          </button>
        ))}
      </div>
    </Dialog>
  );
}

/** Whose chores of the day were all just done, for the celebration. */
const cheering = signal<{ name: string; key: number } | null>(null);
let cheers = 0;

/** Celebrates when a tick finished a person's chores of the day: their items before and after it. */
export function cheerIfDone(before: Item[], after: Item[], person: string | undefined) {
  if (!person) return;
  const was = choresOf(before, person);
  const now = choresOf(after, person);
  if (now.all > 0 && now.done === now.all && was.done < was.all) {
    const key = ++cheers;
    cheering.value = { name: personName(person), key };
    setTimeout(() => {
      if (cheering.peek()?.key === key) cheering.value = null;
    }, 2800);
  }
}

/** The celebration, over the page for a moment. */
export function Celebration() {
  const c = cheering.value;
  if (!c) return null;
  return (
    <div class="todo-cheer" role="status" key={c.key} onClick={() => (cheering.value = null)}>
      <span class="todo-cheer-burst" aria-hidden="true">
        {['🎉', '⭐', '✨', '🌟', '🎊', '⭐'].map((x, i) => (
          <span class={`todo-cheer-bit b${i}`} key={i}>
            {x}
          </span>
        ))}
      </span>
      <span class="todo-cheer-text">{t('todo.cheer', { name: c.name })}</span>
    </div>
  );
}
