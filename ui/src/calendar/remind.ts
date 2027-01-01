// How a reminder is said, in an event's sheet and in Settings › Calendar:
// minutes, hours or days before, and before an event of whole days a time of
// a day before it. Loaded with the sheet and the settings.
import { timeOfDay } from '../text/format';
import { t } from '../text/t';
import { hhmm } from './time';

/** "15 minutes before", "1 day before", "When it starts". */
export function remindText(m: number, allDay = false): string {
  if (allDay) {
    // Before an event of whole days, which starts at midnight: always the
    // time of the day it comes ("The day before, 19:00"; whole days before
    // are at midnight, and say so).
    const days = Math.ceil(m / 1440);
    const time = timeOfDay(hhmm((days * 1440 - m) % 1440));
    if (days === 0) return t('cal.remind_day_of_at', { time });
    return days === 1 ? t('cal.remind_day_before_at', { time }) : t('cal.remind_days_before_at', { count: days, time });
  }
  if (m === 0) return t('cal.remind_at_start');
  if (m % 1440 === 0) return t('cal.remind_days', { count: m / 1440 });
  if (m % 60 === 0) return t('cal.remind_hours', { count: m / 60 });
  return t('cal.remind_minutes', { count: m });
}
