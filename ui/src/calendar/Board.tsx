// A wall panel that starts on the calendar: the family board, a chunk loaded
// only there. Today and the days after it (7 unless the panel says), each a
// column of what happens, large to read across a kitchen, with today's
// chores from Lists beside them, each ticked off by asking who did it. It
// shows what the person the panel is signed in as sees, in their set (the
// panel's, else their last): the hub gives each item at that person's level,
// so a personal calendar of someone else is "Busy" unless its owner shared
// more, and the board never draws a title the level leaves out. Nobody has
// touched it for two minutes: it goes back to today. With its reminders on,
// an event's reminder shows over it as it falls due (the topic names the
// item, the board says it as it holds it), for 10 minutes or until touched.
import { useEffect, useState } from 'preact/hooks';
import type { components } from '../api/schema';
import { Avatar } from '../kit/avatar';
import { IconButton, Spinner, cx } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { onTopic } from '../state/live';
import { warn } from '../lists/api';
import { type DayItem, tickIn, useOverview } from '../lists/todo/store';
import { WhoDialog, personName, usePeople } from '../lists/todo/who';
import { forToday, useDay } from '../lists/todo/words';
import { people } from '../state/system';
import { t } from '../text/t';
import type { CalendarTopic, TimeItem } from './api';
import { dayHeading, ItemRow, timeText, titleOf } from './parts';
import { isNothing, keyOf, selectionOf, useCalendars, useItems } from './store';
import { addDays, itemDays, startOf } from './time';
import './items.css';
import './board.css';

const NothingChosen = lazyPart(() => import('./more').then((m) => m.NothingChosen));

type Options = components['schemas']['PanelCalendar'];
/** How long nobody touches the board before it shows today again. */
const IDLE_MS = 120_000;
/** How long a reminder shows on the board, untouched. */
const REMINDER_MS = 600_000;

export function Board({ options }: { options?: Options | null }) {
  const { all, view } = useCalendars();
  usePeople();
  const today = useDay();
  const [offset, setOffset] = useState(0);
  const [asking, setAsking] = useState<DayItem | null>(null);
  const days = options?.days ?? 7;
  const showChores = options?.chores ?? true;
  useEffect(() => {
    if (!offset) return;
    let tm = setTimeout(() => setOffset(0), IDLE_MS);
    const touched = () => {
      clearTimeout(tm);
      tm = setTimeout(() => setOffset(0), IDLE_MS);
    };
    document.addEventListener('pointerdown', touched, true);
    return () => {
      clearTimeout(tm);
      document.removeEventListener('pointerdown', touched, true);
    };
  }, [offset]);
  const set = view?.sets.find((s) => s.id === (options?.set ?? view.last?.set)) ?? view?.sets[0];
  const first = addDays(today, offset);
  const read = useItems(startOf(first), startOf(addDays(first, days)), all && view ? selectionOf(set) : null);
  const none = !!all && !!view && isNothing(selectionOf(set), all);
  const o = useOverview();
  const chores = showChores && o ? [...o.items.values()].filter((it) => o.lists.get(it.list)?.kind === 'chores' && !it.done && forToday(it, today)) : [];
  const list = Array.from({ length: days }, (_, i) => addDays(first, i));
  const [due, setDue] = useState<TimeItem | null>(null);
  const items = read.items;
  useEffect(() => {
    if (!options?.reminders) return;
    let tm: ReturnType<typeof setTimeout> | undefined;
    const off = onTopic('calendar', (m) => {
      const r = (m.data as CalendarTopic | null)?.reminder;
      const it = r && (items ?? []).find((x) => x.calendar === r.calendar && x.occurrence === r.occurrence);
      // Below `titles` the board reminds nothing: it has no title to say.
      if (!it || it.detail === 'busy') return;
      setDue(it);
      clearTimeout(tm);
      tm = setTimeout(() => setDue(null), REMINDER_MS);
    });
    return () => {
      off();
      clearTimeout(tm);
    };
  }, [options?.reminders, items]);
  return (
    <div class={cx('cal-board', showChores && 'has-chores')} style={{ '--cal-board-days': days }}>
      <div class="cal-board-head">
        <IconButton icon="left" label={t('cal.earlier')} disabled={offset <= 0} onClick={() => setOffset(Math.max(0, offset - days))} />
        <h1 class="cal-board-title">{set?.name ?? t('nav.calendar')}</h1>
        <IconButton icon="right" label={t('cal.later')} onClick={() => setOffset(offset + days)} />
      </div>
      {none && <NothingChosen />}
      <div class="cal-board-days">
        {list.map((d) => {
          const of = (read.items ?? [])
            .filter((it) => {
              const [a, b] = itemDays(it);
              return a <= d && d <= b && it.status !== 'cancelled' && !it.declined;
            })
            .sort((x, y) => Number(y.kind === 'holiday') - Number(x.kind === 'holiday') || Number(y.all_day) - Number(x.all_day) || Date.parse(x.starts) - Date.parse(y.starts));
          return (
            <section key={d} class={cx('cal-board-day', d === today && 'is-today')} aria-labelledby={`b-${d}`}>
              <h2 id={`b-${d}`} class="cal-board-date">
                {dayHeading(d, today)}
              </h2>
              {read.items === null ? (
                <Spinner />
              ) : of.length ? (
                <ul class="cal-rows">
                  {of.map((it) => (
                    <ItemRow key={keyOf(it)} it={it} all={all ?? []} day={d} onOpen={() => undefined} />
                  ))}
                </ul>
              ) : (
                !none && <p class="muted">{t('cal.nothing')}</p>
              )}
            </section>
          );
        })}
      </div>
      {showChores && (
        <section class="cal-board-chores" aria-labelledby="b-chores">
          <h2 id="b-chores" class="cal-board-date">
            {t('cal.chores_today')}
          </h2>
          {chores.length ? (
            <ul class="cal-rows">
              {chores.map((it) => (
                <li key={it.id}>
                  <button type="button" class="cal-row" onClick={() => setAsking(it)}>
                    <span class="cal-row-text">
                      <span class="cal-row-title">{it.text}</span>
                    </span>
                    <span class="avatars">
                      {(it.for ?? []).map((p) => (
                        <Avatar key={p} id={p} name={personName(p)} colour={people.value?.find((x) => x.id === p)?.colour} size="sm" status={false} />
                      ))}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          ) : (
            <p class="muted">{t('cal.chores_none')}</p>
          )}
        </section>
      )}
      {due && (
        <button type="button" class="cal-board-reminder" role="status" onClick={() => setDue(null)}>
          {t('cal.board_reminder', { title: titleOf(due), time: timeText(due) })}
        </button>
      )}
      {asking && <WhoDialog it={asking} onPick={(who) => void tickIn(asking, who).catch(warn)} onClose={() => setAsking(null)} />}
    </div>
  );
}
