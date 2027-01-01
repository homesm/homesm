// The Day view's week strip, loaded with the Day view: the week of the day
// shown, from the person's first day, each day's letter in the UI's
// language; a tap on a day shows it.
import { cx } from '../kit/kit';
import { textLocale } from '../text/format';
import { t } from '../text/t';
import { addDays, today, weekStart } from './time';
import './strip.css';

/** The Day view's week: a tap on a day shows it. */
export function WeekStrip({ day, first, onDay }: { day: string; first: number; onDay: (d: string) => void }) {
  const w = weekStart(day, first);
  const todayIs = today();
  return (
    <div class="cal-strip" role="group" aria-label={t('cal.week')}>
      {Array.from({ length: 7 }, (_, i) => addDays(w, i)).map((d) => (
        <button type="button" key={d} class={cx('cal-strip-day', d === day && 'is-on', d === todayIs && 'is-today')} aria-pressed={d === day} onClick={() => onDay(d)}>
          <span class="small">{new Intl.DateTimeFormat(textLocale(), { weekday: 'narrow', timeZone: 'UTC' }).format(new Date(`${d}T12:00:00Z`))}</span>
          <span class="num">{Number(d.slice(8))}</span>
        </button>
      ))}
    </div>
  );
}
