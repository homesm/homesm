// The lists' part of the API as the list pages use it (docs/contracts/api.md,
// "Lists kept in HomeSM"): a list and its items, read once and then followed
// on the topic `list:<id>`; adding (which brings back what the list ticked off
// or remembers), ticking off, moving and removing items; undoing a tick or a
// removal from the toast that confirms it, while the hub keeps it (30 s). On a
// wall panel the hub knows, items are added and ticked off as the panel's.
import { request } from '../api/client';
import type { components } from '../api/schema';
import type { IconName } from '../kit/icons';
import { errorText } from '../state/errors';
import { panel } from '../state/panel';
import { toast } from '../state/toasts';
import { t } from '../text/t';

export type List = components['schemas']['List'];
export type Item = components['schemas']['ListItem'];
export type Kind = components['schemas']['ListKind'];
export type By = components['schemas']['ListBy'];
type Change = components['schemas']['ListItemChange'];
type Changed = components['schemas']['ListItemChanged'];
type Removed = components['schemas']['ListRemoved'];
type Remembered = components['schemas']['ListRemembered'];
export type Gone = { id: string; removed?: boolean };

/** The kinds, in the order the Lists page shows them. */
export const KINDS: Kind[] = ['shopping', 'todo', 'chores'];
export const KIND_ICON: Record<Kind, IconName> = { shopping: 'cart', todo: 'checklist', chores: 'sparkles' };

/** The wall panel this browser is, when the hub knows it: what it adds and ticks off is the panel's. */
const by = () => (panel.value?.id ? { by: panel.value.id } : {});

const enc = encodeURIComponent;
export const lists = {
  all: () => request<List[]>('GET', '/lists'),
  add: (b: { name: string; place?: string; kind?: Kind }) => request<List>('POST', '/lists', b),
  get: (id: string) => request<List>('GET', `/lists/${enc(id)}`),
  set: (id: string, b: { kind?: Kind; default?: boolean }) => request<List>('PATCH', `/lists/${enc(id)}`, b),
  addItem: (id: string, b: { text: string; due?: string }) => request<Item>('POST', `/lists/${enc(id)}/items`, { ...b, ...by() }),
  change: (id: string, item: string, b: Change) => request<Changed>('PATCH', `/lists/${enc(id)}/items/${enc(item)}`, b.done === undefined ? b : { ...b, ...by() }),
  remove: (id: string, item: string) => request<Removed>('DELETE', `/lists/${enc(id)}/items/${enc(item)}`),
  clear: (id: string) => request<Removed>('POST', `/lists/${enc(id)}/clear`),
  undo: (id: string, undo: string) => request<List>('POST', `/lists/${enc(id)}/undo`, { undo }),
  remembered: (id: string) => request<Remembered[]>('GET', `/lists/${enc(id)}/remembered`),
};

/** Items by position, with what changed merged in and what was removed taken out. */
export function merge(cur: Item[], changed: (Item | Gone)[]): Item[] {
  const out = [...cur];
  for (const c of changed) {
    const i = out.findIndex((x) => x.id === c.id);
    if ((c as Gone).removed) {
      if (i >= 0) out.splice(i, 1);
    } else if (i >= 0) out[i] = c as Item;
    else out.push(c as Item);
  }
  return out.sort((a, b) => a.position - b.position);
}

export const removed = (ids: string[]): Gone[] => ids.map((id) => ({ id, removed: true }));

/** The same text as the hub means it: trimmed, in any case. */
export const sameText = (a: string, b: string) => a.trim().toLocaleLowerCase() === b.trim().toLocaleLowerCase();

/** Who did it, by the name the hub gives. */
export const whoName = (b: By | undefined) => b?.name || t('cause.someone');

export const warn = (e: unknown) => toast({ tone: 'warn', text: errorText(e) });

/** Confirms a change with Undo, which asks the hub to take it back. */
export function offerListUndo(list: string, text: string, undo: string | undefined, then: (l: List) => void) {
  if (!undo) return;
  toast({
    tone: 'ok',
    text,
    key: 'list-undo',
    ttl: 8000,
    actions: [
      {
        label: t('common.undo'),
        run: () =>
          lists.undo(list, undo).then((l) => {
            then(l);
            toast({ tone: 'ok', text: t('changes.undone'), key: 'list-undo' });
          }, warn),
      },
    ],
  });
}
