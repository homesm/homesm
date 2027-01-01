// The calendar events "+" offers to link (AddLink.tsx): the coming ones of
// the calendars the person sees, by day, with when each is. Loaded when
// "Calendar event" is first pressed.
import { cal, type TimeItem } from '../calendar/api';
import { dayHeading, timeText, titleOf } from '../calendar/parts';
import { calendars, readCalendars } from '../calendar/store';
import { itemDays, startOf, today, addDays } from '../calendar/time';
import type { Choice } from '../editor/home';
import type { Part } from './api';

/** How far ahead events are offered, in days. */
const AHEAD = 60;

const partOf = (x: TimeItem): Part => ({
  kind: 'ref',
  to: 'event',
  id: x.event,
  calendar: x.calendar,
  ...(x.occurrence !== x.event ? { occurrence: x.occurrence } : {}),
  alt: x.title,
  starts: x.starts,
  ends: x.ends,
  all_day: x.all_day,
});

/** The events from yesterday on, whose title the person sees: another could not be linked. */
export async function eventChoices(): Promise<Choice<Part>[]> {
  const now = today();
  const at = (days: number) => new Date(startOf(addDays(now, days))).toISOString();
  const [{ items }] = await Promise.all([cal.items(at(-1), at(AHEAD)), readCalendars()]);
  return items
    .filter((x) => x.kind === 'event' && x.detail !== 'busy')
    .map((x) => {
      const from = calendars.value?.find((c) => c.id === x.calendar)?.name;
      return { label: titleOf(x), sub: [timeText(x), from].filter(Boolean).join(' · '), group: dayHeading(itemDays(x)[0], now), data: partOf(x) };
    });
}
