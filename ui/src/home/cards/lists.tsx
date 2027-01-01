// The cards of to-do lists and chores, a chunk loaded with the first one
// shown. Today: what is due today and overdue across the lists the person
// sees (the topic `lists`), Important first, ticked off on the card with
// Undo: the count and the next item on a small card, 3 on a wide one, 7 on
// a large one, up to 20 at the whole width, and more where the card has room
// for them (rows.tsx). Chores: one list of chores for
// today, each person it is for with their avatar and how many of theirs
// are done (a tick when all are), then the chores still to do, large to
// tap, an item for several people with each person's share; on a wall
// panel a tick asks who did it, and a person's last chore of the day is
// celebrated. It follows the topic `list:<id>` while shown.
import type { ComponentChildren } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { request } from '../../api/client';
import { Avatar } from '../../kit/avatar';
import { Icon } from '../../kit/icons';
import { cx } from '../../kit/kit';
import { onTopic, useTopics } from '../../state/live';
import { may, session } from '../../state/system';
import { t } from '../../text/t';
import { type Gone as GoneItem, type Item, type List, merge, offerListUndo, warn } from '../../lists/api';
import { type DayItem, changedIn, useOverview } from '../../lists/todo/store';
import { useDayTick } from '../../lists/todo/Today';
import { Celebration, Flag, Shares, WhoDialog, cheerIfDone, onPanel, personName, usePeople } from '../../lists/todo/who';
import { choresOf, choresPeople, doneToday, dueWords, forToday, inToday, isEach, isLate, useDay } from '../../lists/todo/words';
import type { CardSize } from '../cards';
import { Frame, Gone, partFor, Rows, type CardProps } from './frame';
import './cards.css';
import '../../lists/todo/todo.css';

/** The items a card shows at each size. */
const FIT: Record<CardSize, number> = { small: 1, wide: 3, large: 7, full: 20 };

const first = (a: Item, b: Item) => Number(!!b.important) - Number(!!a.important) || (a.due ?? '￿').localeCompare(b.due ?? '￿') || a.position - b.position;

/** One item on a card: its box, its icon, its text, when it is late. */
function CardRow({ it, control, onTick, children }: { it: Item; control: boolean; onTick: () => void; children?: ComponentChildren }) {
  const late = !!it.due && isLate(it.due);
  return (
    <li class={cx('card-item', 'todo-card-item', it.important && 'is-important')}>
      {children ?? <input type="checkbox" class="list-check" checked={false} disabled={!control} aria-label={t('cards.tick_off', { item: it.text })} onChange={onTick} />}
      {it.icon && (
        <span class="todo-icon" aria-hidden="true">
          {it.icon}
        </span>
      )}
      <span class="grow todo-card-text">
        {it.important && (
          <span class="todo-important" title={t('todo.important')}>
            <Flag size={12} />
          </span>
        )}
        {it.text}
      </span>
      {it.due && late && (
        <span class="small list-late" title={t('todo.late')}>
          {dueWords(it.due)}
        </span>
      )}
    </li>
  );
}

export function TodayCard({ card, size }: CardProps<'today'>) {
  const o = useOverview();
  useDay();
  const [tick, asking] = useDayTick();
  const fit = Math.min(card.options?.items ?? FIT[size], FIT[size]);
  const items = o ? [...o.items.values()].filter((x) => inToday(x, session.value?.person.id)).sort(first) : [];
  const state = !o ? t('value.none') : items.length ? t('list.due', { count: items.length }) : t('todo.today_none');
  return (
    <Frame icon="calendar" name={card.name || t('todo.today')} state={state} href="/lists" class="card-list card-today">
      {items.length > 0 && (
        <Rows
          items={items}
          base={fit}
          most={card.options?.items}
          only={size === 'small'}
          more={(count) => t('cards.more_items', { count })}
          draw={(it) => <CardRow it={it} key={it.id} control={may('control', { device: it.list })} onTick={() => tick(it as DayItem)} />}
        />
      )}
      {asking}
    </Frame>
  );
}

export function ChoresCard({ card, size }: CardProps<'chores'>) {
  const p = partFor(card, 'list');
  const id = p?.device.id;
  const topic = id ? `list:${id}` : null;
  useTopics(topic);
  usePeople();
  const day = useDay();
  const [items, setItems] = useState<Item[] | null>(null);
  const [asking, setAsking] = useState<Item | null>(null);
  useEffect(() => {
    if (!topic || !id) return;
    let live = true;
    request<List>('GET', `/lists/${encodeURIComponent(id)}`).then(
      (l) => live && setItems(merge([], l.items ?? [])),
      () => live && setItems([]),
    );
    const off = onTopic(topic, (m) => {
      if (m.type === 'state' && m.data) setItems(merge([], (m.data as List).items ?? []));
      else if (m.type === 'changed' && Array.isArray(m.data)) setItems((cur) => merge(cur ?? [], m.data as (Item | GoneItem)[]));
    });
    return () => {
      live = false;
      off();
    };
  }, [topic]);
  if (!p) return <Gone name={card.name} />;
  const { device } = p;
  const control = may('control', { device: device.id });
  const all = items ?? [];
  const today = all.filter((x) => forToday(x, day));
  const todo = today.filter((x) => !doneToday(x, day) && !x.done).sort(first);
  const folks = choresPeople(all, day);
  const fit = FIT[size];
  const state = !items ? t('value.none') : todo.length ? t('list.to_do', { count: todo.length }) : today.length ? t('todo.all_done') : t('todo.nothing_today');

  const tick = (it: Item, who?: string) => {
    const before = all;
    request<Item & { undo?: string }>('PATCH', `/lists/${encodeURIComponent(device.id)}/items/${encodeURIComponent(it.id)}`, { done: true, ...(who ? { who } : {}) }).then(
      (x) => {
        const after = before.map((y) => (y.id === x.id ? x : y));
        setItems(after);
        changedIn(device.id, [x]);
        offerListUndo(device.id, x.repeat && !x.done && x.due && !isEach(x) ? t('todo.done_next', { text: x.text, when: dueWords(x.due) }) : t('list.ticked', { text: x.text }), x.undo, (l) => setItems(merge([], l.items ?? [])));
        cheerIfDone(before, after, who ?? (x.for?.length === 1 ? x.for[0] : undefined));
      },
      warn,
    );
  };
  const tap = (it: Item) => (onPanel() ? setAsking(it) : tick(it));

  return (
    <Frame icon="sparkles" name={card.name || device.name} state={state} href={`/lists/${encodeURIComponent(device.id)}`} class="card-list card-chores">
      {folks.length > 0 && (
        <ul class="card-body todo-card-folks" aria-label={t('todo.progress_title')}>
          {folks.map((x) => {
            const c = choresOf(all, x, day);
            const done = c.done === c.all;
            return (
              <li class={cx('todo-card-folk', done && 'is-done')} key={x} title={`${personName(x)}: ${t('todo.progress', { done: c.done, all: c.all })}`}>
                <Avatar id={x} name={personName(x)} size={size === 'small' ? 'sm' : 'md'} status={false} />
                <span class="small num">{done ? <Icon name="check" size={14} /> : `${c.done}/${c.all}`}</span>
                <span class="visually-hidden">{`${personName(x)}: ${t('todo.progress', { done: c.done, all: c.all })}`}</span>
              </li>
            );
          })}
        </ul>
      )}
      {size !== 'small' && todo.length > 0 && (
        <Rows
          class="todo-card-chores"
          items={todo}
          base={fit}
          more={(count) => t('cards.more_items', { count })}
          draw={(it) => (
            <CardRow it={it} key={it.id} control={control} onTick={() => tap(it)}>
              {isEach(it) ? <Shares it={it} control={control} onShare={(who, d) => d && tick(it, who)} /> : undefined}
            </CardRow>
          )}
        />
      )}
      {asking && <WhoDialog it={asking} onPick={(who) => tick(asking, who)} onClose={() => setAsking(null)} />}
      <Celebration />
    </Frame>
  );
}
