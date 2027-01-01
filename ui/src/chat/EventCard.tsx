// A calendar's event a message links, as a card below its words (Links.tsx):
// its title and when it is, which came with the message, in the reader's
// clock and days. Pressing it opens the event's sheet, as the Calendar tab
// does. A part of its own, loaded with the first such card.
import { useEffect, useRef, useState } from 'preact/hooks';
import { cal, type Calendar, type TimeItem } from '../calendar/api';
import { dayLong, timeText } from '../calendar/parts';
import { askHost, calendars, readCalendars } from '../calendar/store';
import { clock, daysBetween, itemDays, today } from '../calendar/time';
import { Row } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { relativeDays, textLocale } from '../text/format';
import { t } from '../text/t';
import type { Part } from './api';

const Sheet = lazyPart(() => import('../calendar/Sheet').then((m) => m.EventSheet));
const AskHost = lazyPart(() => import('../calendar/ask').then((m) => m.AskHost));

type When = Pick<TimeItem, 'starts' | 'ends' | 'all_day'>;

/** A day by its name where it has one, "Yesterday", "Today", "Tomorrow", else its weekday and date. */
function dayName(day: string): string {
  const n = daysBetween(today(), day);
  if (Math.abs(n) > 1) return dayLong(day);
  const w = relativeDays(n);
  return w.charAt(0).toLocaleUpperCase(textLocale()) + w.slice(1);
}

/** When an event is, short: "Tomorrow · 15:45–16:30", "Monday 4 January · All day". */
export function whenText(e: When): string {
  const [first, last] = itemDays(e);
  if (!e.all_day && Date.parse(e.ends) - Date.parse(e.starts) >= 86_400_000)
    return t('cal.days_span', { from: `${dayName(first)} ${clock(e.starts)}`, to: `${dayName(last)} ${clock(e.ends)}` });
  return e.all_day && last > first ? timeText(e) : `${dayName(first)} · ${timeText(e)}`;
}

/** The item of the calendar the message means, as the reader sees it now. */
async function itemOf(p: Part, e: When): Promise<TimeItem | undefined> {
  const from = Date.parse(e.starts) - 86_400_000;
  const to = Date.parse(e.ends) + 86_400_000;
  // No longer than one question may ask for.
  const end = Math.min(to, from + 60 * 86_400_000);
  const { items } = await cal.items(new Date(from).toISOString(), new Date(end).toISOString(), [p.calendar!]);
  const same = items.filter((x) => x.event === p.id);
  return p.occurrence ? same.find((x) => x.occurrence === p.occurrence) : same[0];
}

export function EventCard({ p }: { p: Part }) {
  const [open, setOpen] = useState<{ item: TimeItem; all: Calendar[] } | null>(null);
  const here = useRef(true);
  useEffect(() => () => void (here.current = false), []);
  if (!p.starts || !p.ends) return <Row icon="calendar" title={p.alt || t('cal.untitled')} />;
  const e: When = { starts: p.starts, ends: p.ends, all_day: !!p.all_day };
  const show = async () => {
    try {
      const [item] = await Promise.all([itemOf(p, e), readCalendars()]);
      if (!here.current) return;
      if (item) setOpen({ item, all: calendars.value ?? [] });
      else toast({ tone: 'warn', text: t('chat.thing.no_event') });
    } catch (x) {
      toast({ tone: 'warn', text: errorText(x) });
    }
  };
  return (
    <>
      <Row icon="calendar" title={p.alt || t('cal.untitled')} sub={whenText(e)} onClick={() => void show()} />
      {open && <Sheet item={open.item} all={open.all} onClose={() => setOpen(null)} />}
      {open && askHost.value && <AskHost />}
    </>
  );
}
