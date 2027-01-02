// Every list the person sees, with Today and Mine across them: read once
// (GET /lists/today), followed on the topic `lists` while shown, and read
// again when the home's day changes. The topic sends the lists again when a
// list's kind or default changes or a list is added, and every item of any
// list that changes, which this sorts into Today and Mine itself.
import { signal } from '@preact/signals';
import { useEffect } from 'preact/hooks';
import { request } from '../../api/client';
import type { components } from '../../api/schema';
import { midnight } from '../../text/format';
import { onTopic, useTopics } from '../../state/live';
import { session } from '../../state/system';
import { lists as listsApi, type Gone, type Item, type List } from '../api';
import { inMine, inToday } from './words';

type Overview = components['schemas']['ListsToday'];
export type DayItem = Item & { list: string };

/** The lists by id, and the items of Today and Mine by id. */
export const overview = signal<{ lists: Map<string, List>; items: Map<string, DayItem> } | null>(null);

const me = () => session.peek()?.person.id;
const keeps = (it: Item) => inToday(it, me()) || inMine(it, me());

function put(o: Overview) {
  overview.value = { lists: new Map(o.lists.map((l) => [l.id, l])), items: new Map(o.items.map((x) => [x.id, x])) };
}

/** Items of one list that changed: each kept, replaced or dropped. */
export function changedIn(list: string, changed: (Item | Gone)[]) {
  const cur = overview.peek();
  if (!cur) return;
  const items = new Map(cur.items);
  for (const c of changed) {
    if ((c as Gone).removed || !keeps(c as Item)) items.delete(c.id);
    else items.set(c.id, { ...(c as Item), list });
  }
  overview.value = { ...cur, items };
}

let started = false;
let timer: ReturnType<typeof setTimeout> | undefined;
const read = () =>
  request<Overview>('GET', '/lists/today').then(put, () => undefined);

/** Reads it again at the home's next midnight, and every one after. */
function atMidnight() {
  clearTimeout(timer);
  let at = midnight(Date.now() + 86400_000);
  if (at <= Date.now()) at = Date.now() + 3600_000;
  timer = setTimeout(() => {
    void read();
    atMidnight();
  }, Math.min(at - Date.now() + 1000, 2 ** 31 - 1));
}

function start() {
  if (started) return;
  started = true;
  onTopic('lists', (m) => {
    const d = m.data as Partial<Overview> & { list?: string; items?: (Item | Gone)[] };
    if (m.type === 'state' && d?.lists && d.items) put(d as Overview);
    else if (m.type === 'changed' && d?.list && Array.isArray(d.items)) changedIn(d.list, d.items);
    else if (m.type === 'changed' && d?.lists) {
      const cur = overview.peek();
      if (cur) overview.value = { ...cur, lists: new Map(d.lists.map((l) => [l.id, l])) };
    }
  });
  void read();
  atMidnight();
}

/** The overview, followed while the caller is shown. */
export function useOverview() {
  useTopics('lists');
  useEffect(start, []);
  return overview.value;
}

/** Ticks an item of Today or Mine off on its list, at once here and then as the hub answers. */
export function tickIn(it: DayItem, who?: string) {
  changedIn(it.list, [{ ...it, done: true }]);
  return listsApi.change(it.list, it.id, { done: true, ...(who ? { who } : {}) }).then(
    (x) => {
      changedIn(it.list, [x]);
      return x;
    },
    (e) => {
      changedIn(it.list, [it]);
      throw e;
    },
  );
}
