// The events that link a list, on the list's page: "For: 🛒 Go to the
// store, Fri 17:00", each leading to its day in the Calendar tab with its
// sheet open (`&open=<occurrence>&calendar=`). Only
// events the person sees from `titles` up (GET /calendar/linked/{list}); a
// person who may not see an event sees nothing of it here.
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { request } from '../api/client';
import type { components } from '../api/schema';
import { Icon } from '../kit/icons';
import { onTopic, useTopics } from '../state/live';
import { calendarDay, clockDate, time } from '../text/format';
import { today } from './todo/words';
import { t } from '../text/t';

type TimeItem = components['schemas']['TimeItem'];

/** The Calendar tab on an event's day, with its sheet open. */
export const eventHref = (it: Pick<TimeItem, 'occurrence' | 'calendar'>, day: string) =>
  `/calendar?${new URLSearchParams({ view: 'day', date: day, open: it.occurrence, calendar: it.calendar })}`;

export function ListEvents({ list }: { list: string }) {
  useTopics('calendar');
  const [items, setItems] = useState<TimeItem[]>([]);
  useEffect(() => {
    const read = () => request<{ items: TimeItem[] }>('GET', `/calendar/linked/${encodeURIComponent(list)}`).then((r) => setItems(r.items), () => setItems([]));
    void read();
    return onTopic('calendar', () => void read());
  }, [list]);
  if (!items.length) return null;
  return (
    <p class="list-for small" role="note">
      <Icon name="calendar" size={14} />
      <span>{t('list.for_events')}</span>
      {items.map((it, i) => {
        const day = it.all_day ? it.starts.slice(0, 10) : today(Date.parse(it.starts));
        return (
          <span key={it.occurrence}>
            {i > 0 && '; '}
            <Link href={eventHref(it, day)}>{`${it.icon ? `${it.icon} ` : ''}${it.title ?? ''}, ${it.all_day ? calendarDay(day) : `${clockDate(it.starts, 'short')} ${time(Date.parse(it.starts))}`}`}</Link>
          </span>
        );
      })}
    </p>
  );
}
