// Today and Mine, at the top of the Lists page, across every list the
// person sees: what is due today or overdue, and what is for them; each
// item with its list, its due date in words and Important first, ticked
// off here with Undo (on a wall panel, asking who did it). Five of each
// show, the rest on "Show all".
import type { JSX } from 'preact';
import { useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { Icon } from '../../kit/icons';
import { cx } from '../../kit/kit';
import { session } from '../../state/system';
import { t } from '../../text/t';
import { offerListUndo, warn } from '../api';
import { type DayItem, tickIn, useOverview } from './store';
import { Flag, WhoDialog, onPanel } from './who';
import { dueWords, inMine, inToday, isLate, repeatWords, useDay } from './words';
import './todo.css';

const SHOWN = 5;

const soonest = (a: DayItem, b: DayItem) => Number(!!b.important) - Number(!!a.important) || (a.due ?? '￿').localeCompare(b.due ?? '￿') || a.position - b.position;

/** One row: the box, the item, its list and when. */
export function DayRow({ it, listName, onTick }: { it: DayItem; listName?: string; onTick: (it: DayItem) => void }) {
  const late = !!it.due && isLate(it.due);
  return (
    <li class={cx('list-item', 'todo-item', it.important && 'is-important')}>
      <input type="checkbox" class="list-check" checked={false} aria-label={t('cards.tick_off', { item: it.text })} onChange={() => onTick(it)} />
      {it.icon && (
        <span class="todo-icon" aria-hidden="true">
          {it.icon}
        </span>
      )}
      <Link href={`/lists/${encodeURIComponent(it.list)}`} class="list-text todo-text">
        <span class="todo-title">
          {it.important && (
            <span class="todo-important" title={t('todo.important')}>
              <Flag size={14} />
              <span class="visually-hidden">{t('todo.important')}</span>
            </span>
          )}
          <span class="todo-words">{it.text}</span>
        </span>
        <span class="todo-meta small">
          {listName && <span class="muted">{listName}</span>}
          {it.due && (
            <span class={cx('todo-due', late ? 'list-late' : 'is-today')}>
              <Icon name={late ? 'warn' : 'clock'} size={13} />
              {late && <span class="visually-hidden">{t('todo.late')}</span>}
              {dueWords(it.due)}
            </span>
          )}
          {it.repeat && (
            <span class="muted todo-repeat">
              <Icon name="refresh" size={13} />
              {repeatWords(it.repeat)}
            </span>
          )}
        </span>
      </Link>
    </li>
  );
}

/** Ticks an item of the overview off, asking who did it on a wall panel. */
export function useDayTick(): [(it: DayItem) => void, JSX.Element | null] {
  const [asking, setAsking] = useState<DayItem | null>(null);
  const me = session.value?.person.id;
  const run = (it: DayItem, who?: string) =>
    void tickIn(it, who ?? ((it.for?.length ?? 0) >= 2 && it.for?.includes(me ?? '') ? me : undefined)).then(
      (x) => offerListUndo(it.list, x.repeat && !x.done && x.due ? t('todo.done_next', { text: x.text, when: dueWords(x.due) }) : t('list.ticked', { text: x.text }), x.undo, () => undefined),
      warn,
    );
  const tick = (it: DayItem) => (onPanel() ? setAsking(it) : run(it));
  return [tick, asking && <WhoDialog it={asking} onPick={(p) => run(asking, p)} onClose={() => setAsking(null)} />];
}

function Rows({ title, icon, items, names, none, onTick }: { title: string; icon: 'calendar' | 'user'; items: DayItem[]; names: Map<string, string>; none: string; onTick: (it: DayItem) => void }) {
  const [all, setAll] = useState(false);
  const shown = all ? items : items.slice(0, SHOWN);
  return (
    <section class="card todo-day" aria-label={title}>
      <h2 class="lists-kind-title">
        <Icon name={icon} size={18} />
        {title}
        <span class="count">{items.length}</span>
      </h2>
      {items.length ? (
        <ul class="list-items">
          {shown.map((it) => (
            <DayRow it={it} listName={names.get(it.list)} onTick={onTick} key={it.id} />
          ))}
        </ul>
      ) : (
        <p class="small muted">{none}</p>
      )}
      {items.length > SHOWN && (
        <button type="button" class="link-btn small" onClick={() => setAll(!all)}>
          {all ? t('todo.show_fewer') : t('todo.show_all', { count: items.length })}
        </button>
      )}
    </section>
  );
}

/** Today and Mine across the lists. */
export function TodayAndMine() {
  const o = useOverview();
  useDay();
  const [tick, asking] = useDayTick();
  const me = session.value?.person.id;
  if (!o) return null;
  const items = [...o.items.values()];
  const names = new Map([...o.lists.values()].map((l) => [l.id, l.name]));
  const today = items.filter((x) => inToday(x, me)).sort(soonest);
  const mine = items.filter((x) => inMine(x, me)).sort(soonest);
  return (
    <div class="todo-days">
      <Rows title={t('todo.today')} icon="calendar" items={today} names={names} none={t('todo.today_none')} onTick={tick} />
      {mine.length > 0 && <Rows title={t('todo.mine')} icon="user" items={mine} names={names} none="" onTick={tick} />}
      {asking}
    </div>
  );
}
