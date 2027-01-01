// The Calendar tab's month, a chunk loaded with the Month view: six weeks
// from the one the month starts in, whose density follows the width (dots,
// then bars, then titles). An item of several days is one bar across its
// days, in a lane of its own in each week, cut at the week's edge with an
// arrow; on a phone a thin line where a one-day item is a dot. It follows
// the ARIA grid pattern: arrows move by day and week, Home and End to the
// week's ends, Page Up and Page Down by month, Enter opens the day. A chip
// that clashes has the warn sign with words; a cell too narrow for titles has
// it beside its date, and its words say how many clashes the day has.
import { useEffect, useRef, useState } from 'preact/hooks';
import { Icon } from '../kit/icons';
import { cx } from '../kit/kit';
import { textLocale, weekday } from '../text/format';
import { t } from '../text/t';
import type { TimeItem } from './api';
import { chipTitle, ClashSign, coloursOf, DayType, dayHeading, ListSign, paint } from './parts';
import { keyOf } from './store';
import { addDays, clock, dayOf, daysBetween, isoWeek, itemDays, monthGrid, today, weekdayOf } from './time';
import type { ViewProps } from './views';
import './month.css';

/** The emoji a dot gives way to on a narrow month: the item's own icon, or a birthday's cake. */
const iconOf = (it: TimeItem) => (it.detail === 'busy' ? '' : (it.icon ?? (chipTitle(it).startsWith('🎂') ? '🎂' : '')));

/** The day an item is shown on first: its own date, or the day it starts in the home. */
const firstDayOf = (it: TimeItem) => (it.all_day ? it.starts.slice(0, 10) : dayOf(it.starts));

/** The items of several days that touch a week, each in the first lane free across its days there. */
function lanesOf(items: TimeItem[], week: string[]): TimeItem[][] {
  const lanes: TimeItem[][] = [];
  const spans = items
    .map((it) => [it, ...itemDays(it)] as const)
    .filter(([, a, b]) => a < b && a <= week[6]! && b >= week[0]!)
    .sort((x, y) => x[1].localeCompare(y[1]) || y[2].localeCompare(x[2]));
  for (const [it, a, b] of spans) {
    const free = (l: TimeItem[]) => l.every((o) => {
      const [c, d] = itemDays(o);
      return d < a || c > b;
    });
    const lane = lanes.find(free);
    if (lane) lane.push(it);
    else lanes.push([it]);
  }
  return lanes;
}

export interface MonthProps extends ViewProps {
  /** A day of the month shown. */
  date: string;
  first: number;
  weekNumbers?: boolean;
  types: Map<string, string>;
  /** Opens a day (the Day view). */
  onDay: (day: string) => void;
  /** Moves the month shown, for a key that leaves it. */
  onDate: (day: string) => void;
}

/**
 * A day whose cell takes the focus once its month is drawn: a key that leaves
 * the month reads the new range, and the month is drawn anew after it.
 */
let refocus: string | null = null;

export function Month({ date, first, items, all, onOpen, onDay, onDate, weekNumbers, types, clash }: MonthProps) {
  const grid = monthGrid(date, first);
  const todayIs = today();
  const month = date.slice(0, 7);
  const [focus, setFocus] = useState(date);
  const ref = useRef<HTMLDivElement>(null);
  const moved = useRef(false);
  useEffect(() => setFocus(date), [date]);
  useEffect(() => {
    if (!moved.current && refocus === null) return;
    const cell = ref.current?.querySelector<HTMLElement>(`[data-cell="${refocus ?? focus}"]`);
    if (!cell) return;
    moved.current = false;
    refocus = null;
    cell.focus();
  }, [focus, date]);
  // Items of one day by day; those of several days go in lanes, week by week.
  const by = new Map<string, TimeItem[]>();
  for (const it of items) {
    const [a, b] = itemDays(it);
    if (a === b) by.set(a, [...(by.get(a) ?? []), it]);
  }
  const go = (d: string) => {
    moved.current = true;
    setFocus(d);
    if (d.slice(0, 7) !== month) {
      refocus = d;
      onDate(d);
    }
  };
  const key = (e: KeyboardEvent, d: string) => {
    const wd = (weekdayOf(d) - first + 7) % 7;
    const steps: Record<string, () => string> = {
      ArrowRight: () => addDays(d, 1),
      ArrowLeft: () => addDays(d, -1),
      ArrowDown: () => addDays(d, 7),
      ArrowUp: () => addDays(d, -7),
      Home: () => addDays(d, -wd),
      End: () => addDays(d, 6 - wd),
      PageDown: () => shiftMonth(d, 1),
      PageUp: () => shiftMonth(d, -1),
    };
    const f = steps[e.key];
    if (f) {
      e.preventDefault();
      go(f());
    } else if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      onDay(d);
    }
  };
  const weeks = Array.from({ length: 6 }, (_, w) => grid.slice(w * 7, w * 7 + 7));
  return (
    <div class="cal-month" role="grid" aria-label={new Intl.DateTimeFormat(textLocale(), { month: 'long', year: 'numeric', timeZone: 'UTC' }).format(new Date(`${date}T12:00:00Z`))} ref={ref}>
      <div role="row" class="cal-month-row is-head">
        {weekNumbers && <span class="cal-wn" aria-hidden="true" />}
        {weeks[0]!.map((d) => (
          <span role="columnheader" key={d} class="cal-month-wd">
            {weekday(weekdayOf(d))}
          </span>
        ))}
      </div>
      {weeks.map((w) => {
        const lanes = lanesOf(items, w);
        return (
        <div role="row" class="cal-month-row" key={w[0]}>
          {weekNumbers && (
            <span class="cal-wn num" aria-hidden="true">
              {isoWeek(w[3]!)}
            </span>
          )}
          {w.map((d, i) => {
            const list = (by.get(d) ?? []).sort((x, y) => Number(y.all_day) - Number(x.all_day) || Date.parse(x.starts) - Date.parse(y.starts));
            const here = lanes.map((l) => l.find((it) => itemDays(it)[0] <= d && d <= itemDays(it)[1]));
            const count = list.length + here.filter(Boolean).length;
            // Each clash once, whichever of its two items the day holds.
            const pairs = new Set([...list, ...here].flatMap((it) => (it ? (clash?.get(keyOf(it)) ?? []).map((c) => [keyOf(it), keyOf(c.it)].sort().join(' ')) : []))).size;
            const room = Math.max(2, 4 - lanes.length);
            return (
              <div
                role="gridcell"
                key={d}
                data-cell={d}
                tabIndex={d === focus ? 0 : -1}
                aria-selected={d === focus}
                aria-label={`${dayHeading(d, todayIs)}: ${count ? t('cal.n_events', { count }) : t('cal.no_events')}${pairs ? `, ${t('cal.n_clashes', { count: pairs })}` : ''}`}
                class={cx('cal-cell', d.slice(0, 7) !== month && 'is-other', d === todayIs && 'is-today', types.get(d) && `is-${types.get(d)}`)}
                onKeyDown={(e) => key(e, d)}
                onClick={() => {
                  setFocus(d);
                  onDay(d);
                }}
              >
                <span class="cal-cell-date num">{Number(d.slice(8))}</span>
                {pairs > 0 && <Icon name="warn" size={12} class="cal-cell-clash" />}
                <DayType type={types.get(d)} />
                <span class="cal-cell-items">
                  {here.map((it, n) => {
                    if (!it)
                      return (
                        <span key={`gap${n}`} class="cal-mitem is-span is-gap">
                          <span class="cal-mitem-text">{'\u00a0'}</span>
                        </span>
                      );
                    const [a, b] = itemDays(it);
                    const start = a === d || i === 0;
                    return (
                      <span
                        key={keyOf(it)}
                        class={cx('cal-mitem', 'is-span', start && 'is-start', a < d && i === 0 && 'is-before', b > d && i === 6 && 'is-after', b === d && 'is-end', it.kind === 'holiday' && 'is-holiday')}
                        style={{ ...paint(coloursOf(it, all)), '--cal-days': String(1 + Math.min(6 - i, Math.max(0, daysBetween(d, b)))) }}
                        onClick={(e) => {
                          e.stopPropagation();
                          onOpen(it);
                        }}
                      >
                        <span class="cal-mitem-text">{start ? chipTitle(it) : '\u00a0'}</span>
                        {start && <ListSign it={it} />}
                        {start && <ClashSign list={clash?.get(keyOf(it))} />}
                      </span>
                    );
                  })}
                  {list.slice(0, room).map((it) => (
                    <span
                      key={keyOf(it)}
                      class={cx('cal-mitem', it.all_day && 'is-allday', it.kind === 'holiday' && 'is-holiday', iconOf(it) && 'has-icon')}
                      style={paint(coloursOf(it, all))}
                      onClick={(e) => {
                        e.stopPropagation();
                        onOpen(it);
                      }}
                    >
                      <span class="cal-mitem-icon" aria-hidden="true">
                        {iconOf(it)}
                      </span>
                      <span class="cal-mitem-text">{it.all_day || firstDayOf(it) !== d ? chipTitle(it) : `${clock(it.starts)} ${chipTitle(it)}`}</span>
                      <ListSign it={it} />
                      <ClashSign list={clash?.get(keyOf(it))} />
                    </span>
                  ))}
                  {list.length > room && <span class="cal-more small">{t('cal.more_n', { count: list.length - room })}</span>}
                </span>
              </div>
            );
          })}
        </div>
        );
      })}
    </div>
  );
}

/** A day moved by whole months, its day of the month kept where the month has it. */
function shiftMonth(d: string, n: number): string {
  const y = Number(d.slice(0, 4));
  const m = Number(d.slice(5, 7)) - 1 + n;
  const last = new Date(Date.UTC(y, m + 1, 0)).getUTCDate();
  const day = Math.min(Number(d.slice(8, 10)), last);
  return new Date(Date.UTC(y, m, day)).toISOString().slice(0, 10);
}
