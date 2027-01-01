// The Calendar tab's views, drawn by HomeSM with no calendar library: a
// list of what is coming (Upcoming, also the screen reader's view) and a
// time grid of 1 to 14 days (Day, Week, a work week, N days); the month is
// month.tsx. Times are the home's, or the device's while the person is away
// and chose so (time.ts). An item of several days shows once in Upcoming,
// "until Sun, Nov 29", and as one bar across its days in the time grid's all-day
// row, with an arrow where it goes on past the days shown. In the time grid
// an empty half hour is tapped, or empty time dragged over, to add an event
// (a mouse shows "+ 2:00 PM" on the half hour under it, and the new event's
// time stays marked while its sheet is open), and an event the
// person may move is dragged to move it and by its lower edge to make it
// longer or shorter, with the shared pointer helper (kit/press.ts); the
// event's sheet has the same without dragging (dates, "Move to tomorrow",
// "+15 min"). An event that clashes with another of its person's has a
// warn sign with words (clash.ts), and the time a new or moved event takes
// in the grid is marked so while it clashes.
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { Icon } from '../kit/icons';
import { cx } from '../kit/kit';
import { draggedJustNow, press } from '../kit/press';
import { dateLocale, weekday } from '../text/format';
import { t } from '../text/t';
import type { Calendar, TimeItem } from './api';
import { type Clash, clashesAt, movedClashes, whoOf } from './clash';
import { chipTitle, ClashSign, clashWords, coloursOf, DayType, dayHeading, ItemMark, ItemRow, ListSign, Signs, paint, spanText, timeText, titleOf } from './parts';

export { DayType, ItemRow };
import { keyOf } from './store';
import { addDays, clock, dayOf, instant, itemDays, minuteOf, startOf, today, weekOfDays, weekdayOf, zone } from './time';

/** One step of the grid when an event or empty time is dragged, in minutes. */
export const STEP = 15;
/** What a tap on empty time chooses: the half hour under it, in minutes. */
export const SLOT = 30;
/** The height of an hour in the time grid, in px (`--cal-hour`). */
export const HOUR_PX = 48;

export interface ViewProps {
  items: TimeItem[];
  all: Calendar[];
  onOpen: (it: TimeItem) => void;
  /** The items' clashes, by key (clash.ts). */
  clash?: Map<string, Clash[]>;
}

// ------------------------------------------------------------------ Upcoming

/** What is coming, day by day from the first day shown; days with nothing are left out. */
export function Upcoming({ items, all, onOpen, from, days, types, clash }: ViewProps & { from: string; days: number; types: Map<string, string> }) {
  const todayIs = today();
  const by = new Map<string, TimeItem[]>();
  for (const it of items) {
    // An item of several days shows once, on the first day shown it is on.
    const a = itemDays(it)[0];
    const d = a < from ? from : a;
    by.set(d, [...(by.get(d) ?? []), it]);
  }
  const shown = [...by.keys()].filter((d) => d >= from && d < addDays(from, days)).sort();
  if (!shown.length)
    return (
      <p class="cal-nothing">
        <span aria-hidden="true">🌤️</span>
        {t('cal.nothing_until', { day: dayHeading(addDays(from, days - 1), todayIs) })}
      </p>
    );
  return (
    <div class="cal-upcoming">
      {shown.map((d) => (
        <section key={d} class="cal-up-day" aria-labelledby={`up-${d}`}>
          <h3 class={cx('cal-up-head', d === todayIs && 'is-today')} id={`up-${d}`}>
            {dayHeading(d, todayIs)} <DayType type={types.get(d)} />
          </h3>
          <ul class="cal-rows">
            {by
              .get(d)!
              .sort((x, y) => Number(y.kind === 'holiday') - Number(x.kind === 'holiday') || Number(y.all_day) - Number(x.all_day) || Date.parse(x.starts) - Date.parse(y.starts))
              .map((it) => (
                <ItemRow key={keyOf(it)} it={it} all={all} day={d} onOpen={onOpen} clash={clash?.get(keyOf(it))} />
              ))}
          </ul>
        </section>
      ))}
    </div>
  );
}

// ------------------------------------------------------------------ the time grid

interface Placed {
  it: TimeItem;
  top: number;
  bottom: number;
  col: number;
  cols: number;
}

/** A day's timed pieces, packed side by side where they overlap. */
export function pack(items: TimeItem[], day: string): Placed[] {
  const from = startOf(day);
  const to = startOf(addDays(day, 1));
  const pieces = items
    .filter((it) => !it.all_day && Date.parse(it.starts) < to && Math.max(Date.parse(it.ends), Date.parse(it.starts) + 1) > from)
    .map((it) => {
      const s = Math.max(Date.parse(it.starts), from);
      const e = Math.min(Math.max(Date.parse(it.ends), Date.parse(it.starts) + STEP * 60_000), to);
      const top = s <= from ? 0 : minuteOf(s);
      const bottom = e >= to ? 1440 : Math.max(top + STEP, minuteOf(e) || 1440);
      return { it, top, bottom, col: 0, cols: 1 };
    })
    .sort((a, b) => a.top - b.top || b.bottom - a.bottom);
  let group: Placed[] = [];
  let end = -1;
  const close = () => {
    const n = Math.max(1, ...group.map((g) => g.col + 1));
    for (const g of group) g.cols = n;
    group = [];
  };
  for (const p of pieces) {
    if (p.top >= end) close();
    const taken = new Set(group.filter((g) => g.bottom > p.top).map((g) => g.col));
    let c = 0;
    while (taken.has(c)) c++;
    p.col = c;
    group.push(p);
    end = Math.max(end, p.bottom);
  }
  close();
  return pieces;
}

/** Minutes of the day under the pointer in a day's column, on the grid's step. */
function minuteAt(col: HTMLElement, y: number, hour: number): number {
  const r = col.getBoundingClientRect();
  const m = ((y - r.top) / hour) * 60;
  return Math.max(0, Math.min(1440 - STEP, Math.round(m / STEP) * STEP));
}

/** The start of the half hour under the pointer: a tap between 2:00 and 2:30 is 2:00. */
export function slotAt(col: HTMLElement, y: number, hour = HOUR_PX): number {
  const m = ((y - col.getBoundingClientRect().top) / hour) * 60;
  return Math.max(0, Math.min(1440 - SLOT, Math.floor(m / SLOT) * SLOT));
}

/** The day's column under the pointer. */
const columnAt = (x: number, y: number) => document.elementFromPoint(x, y)?.closest<HTMLElement>('[data-day]') ?? null;

interface Ghost {
  key: string;
  day: string;
  top: number;
  bottom: number;
}

export interface GridProps extends ViewProps {
  days: string[];
  /** Adds an event at a slot: a day and its minutes, with an end when dragged over. */
  onSlot: (day: string, from: number, to?: number) => void;
  /** Whether a tap on empty time adds an event (or first a calendar to hold it). */
  adds?: boolean;
  /** The new event whose sheet is open: its time stays marked in the grid. */
  pending?: { starts: string; ends: string; calendar?: string; people?: string[] };
  /** The calendar a new event goes to, whose people a new event's time clashes for. */
  target?: string;
  /** An event moved or made longer: its new start and end. */
  onMove: (it: TimeItem, starts: number, ends: number) => void;
  working?: { from: string; to: string; days?: string[] };
  second?: string;
  weekNumbers?: boolean;
  types: Map<string, string>;
}

/**
 * Where an item of whole days, or of 24 hours or more, lies across the days
 * shown: its columns, whether it goes on past either edge, and how far into
 * its first column a timed one begins and before the end of its last it
 * ends, as parts of its width.
 */
export function barOf(it: TimeItem, days: string[]) {
  const [a, b] = itemDays(it);
  const first = days[0]!;
  const last = days[days.length - 1]!;
  if (b < first || a > last) return null;
  const from = a < first ? 0 : days.indexOf(a);
  const span = (b > last ? days.length : days.indexOf(b) + 1) - from;
  const part = (at: string, day: string) => (Date.parse(at) - startOf(day)) / (startOf(addDays(day, 1)) - startOf(day)) / span;
  return {
    col: `${from + 1} / span ${span}`,
    before: a < first,
    after: b > last,
    start: it.all_day || a < first ? 0 : part(it.starts, a),
    end: it.all_day || b > last ? 0 : 1 / span - part(it.ends, b),
  };
}

/** The hour labels down the side, in the zone shown and, when chosen, a second zone. */
function Hours({ second, day }: { second?: string; day: string }) {
  const hours = Array.from({ length: 24 }, (_, h) => h);
  const label = (h: number, tz?: string) => {
    const at = instant(day, h * 60);
    return tz ? new Intl.DateTimeFormat(dateLocale(), { hour: 'numeric', timeZone: tz }).format(at) : clock(at);
  };
  return (
    <div class="cal-hours" aria-hidden="true">
      {hours.map((h) => (
        <span key={h} class="cal-hour" style={{ top: `calc(${h} * var(--cal-hour))` }}>
          {h > 0 && (
            <>
              <span>{label(h)}</span>
              {second && <span class="cal-hour-2">{label(h, second)}</span>}
            </>
          )}
        </span>
      ))}
    </div>
  );
}

export function TimeGrid({ days, items, all, onOpen, onSlot, adds = true, pending, target, onMove, working, second, weekNumbers, types, clash }: GridProps) {
  const scroller = useRef<HTMLDivElement>(null);
  const [ghost, setGhost] = useState<Ghost | null>(null);
  // The half hour under a mouse, where a click adds an event.
  const [hover, setHover] = useState<{ day: string; m: number } | null>(null);
  const [now, setNow] = useState(Date.now());
  const todayIs = today();
  // The grid opens at the working hours, or an hour before now on today.
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const at = days.includes(todayIs) ? Math.max(0, minuteOf(Date.now()) - 60) : working ? Number(working.from.slice(0, 2)) * 60 : 7 * 60;
    el.scrollTop = (at / 60) * HOUR_PX;
  }, [days[0], days.length]);
  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), 60_000);
    return () => clearInterval(id);
  }, []);
  const allDay = items.filter((it) => it.all_day || Date.parse(it.ends) - Date.parse(it.starts) >= 86400_000);
  const pend = pending && placeOf(pending);
  const timed = items.filter((it) => !allDay.includes(it));
  const wd = (d: string) => ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'][weekdayOf(d)]!;
  /** What a new or moved event's time clashes with among the items shown: a new one's for its people, else its calendar's. */
  const warnOf = (key: string, s: number, e: number, p?: { calendar?: string; people?: string[] }) => {
    if (key !== 'new') {
      const it = items.find((x) => keyOf(x) === key);
      return it ? movedClashes(items, all, it, s, e) : [];
    }
    const c = p?.calendar ?? target;
    return c ? clashesAt(items, all, s, e, whoOf({ calendar: c, people: p?.people, detail: 'full' }, all)) : [];
  };
  const off = (d: string, m: number) => !!working && (!working.days?.length || working.days.includes(wd(d))) && (m < Number(working.from.slice(0, 2)) * 60 + Number(working.from.slice(3, 5)) || m >= Number(working.to.slice(0, 2)) * 60 + Number(working.to.slice(3, 5)));

  /** Dragging an event, or its lower edge. */
  const grab = (e: PointerEvent, it: TimeItem, day: string, p: Placed, edge: boolean) => {
    if (!it.can?.includes('move')) return;
    e.stopPropagation();
    const col = (e.currentTarget as HTMLElement).closest<HTMLElement>('[data-day]');
    if (!col) return;
    const grabbed = minuteAt(col, e.clientY, HOUR_PX) - p.top;
    const length = Math.max(STEP, Math.round((Date.parse(it.ends) - Date.parse(it.starts)) / 60_000));
    let g: Ghost | null = null;
    press(e, {
      scroller: scroller.current,
      now: edge && e.pointerType === 'mouse',
      lift: (x, y) => {
        g = { key: keyOf(it), day, top: p.top, bottom: p.bottom };
        setGhost(g);
        void x;
        void y;
      },
      move: (x, y) => {
        const c = edge ? col : (columnAt(x, y) ?? col);
        const m = minuteAt(c, y, HOUR_PX);
        const d = c.dataset.day!;
        g = edge ? { key: keyOf(it), day, top: p.top, bottom: Math.max(p.top + STEP, m + STEP) } : { key: keyOf(it), day: d, top: Math.max(0, m - grabbed), bottom: Math.max(0, m - grabbed) + length };
        setGhost(g);
      },
      end: (drop) => {
        setGhost(null);
        if (!drop || !g) return;
        const starts = edge ? Date.parse(it.starts) : instant(g.day, g.top);
        const ends = edge ? instant(day, g.bottom) : starts + length * 60_000;
        if (starts !== Date.parse(it.starts) || ends !== Date.parse(it.ends)) onMove(it, starts, ends);
      },
    });
  };

  /** Dragging over empty time: a new event from where it began to where it is let go. */
  const sweep = (e: PointerEvent, day: string) => {
    if (!adds || (e.target as HTMLElement).closest('.cal-event')) return;
    setHover(null);
    const col = e.currentTarget as HTMLElement;
    const from = minuteAt(col, e.clientY, HOUR_PX);
    let g: Ghost | null = null;
    press(e, {
      scroller: scroller.current,
      lift: () => setGhost((g = { key: 'new', day, top: from, bottom: from + STEP * 2 })),
      move: (_x, y) => {
        const m = minuteAt(col, y, HOUR_PX);
        setGhost((g = { key: 'new', day, top: Math.min(from, m), bottom: Math.max(from, m) + STEP }));
      },
      end: (drop) => {
        setGhost(null);
        if (drop && g) onSlot(day, g.top, g.bottom);
      },
    });
  };

  return (
    <div class="cal-grid" style={{ '--cal-days': days.length }}>
      <div class="cal-grid-head" role="row">
        <span class="cal-corner">{weekNumbers && <span class="cal-week">{t('cal.week_n', { n: weekOfDays(days) })}</span>}</span>
        {days.map((d) => (
          <span key={d} class={cx('cal-col-head', d === todayIs && 'is-today', types.get(d) && `is-${types.get(d)}`)} role="columnheader">
            <span class="cal-col-day">{weekday(weekdayOf(d))}</span> <span class="cal-col-date num">{Number(d.slice(8))}</span>
            <DayType type={types.get(d)} />
          </span>
        ))}
      </div>
      {allDay.length > 0 && (
        <div class="cal-allday">
          <span class="cal-corner small muted">
            <span>{t('cal.all_day')}</span>
          </span>
          <ul class="cal-bars">
            {allDay.map((it) => {
              const b = barOf(it, days);
              return (
                b && (
                  <li key={keyOf(it)} style={{ gridColumn: b.col, marginInlineStart: `${b.start * 100}%`, marginInlineEnd: `${b.end * 100}%` }}>
                    <button type="button" class={cx('cal-chip', it.kind === 'holiday' && 'is-holiday', b.before && 'is-before', b.after && 'is-after')} style={paint(coloursOf(it, all))} onClick={() => onOpen(it)}>
                      <span>
                        <span>
                          {chipTitle(it)}
                          {!it.all_day && <span class="muted"> {spanText(it)}</span>}
                        </span>
                        <ListSign it={it} />
                      </span>
                    </button>
                  </li>
                )
              );
            })}
          </ul>
        </div>
      )}
      {days.length === 1 && !items.some((it) => itemDays(it)[0] <= days[0]! && days[0]! <= itemDays(it)[1]) && (
        <p class="cal-free">
          <span aria-hidden="true">🌿</span> {t('cal.free_day')}
        </p>
      )}
      <div class="cal-grid-body" ref={scroller}>
        <Hours second={second} day={days[0]!} />
        {days.map((d) => (
          <div
            key={d}
            class={cx('cal-col', d === todayIs && 'is-today', types.get(d) && `is-${types.get(d)}`)}
            data-day={d}
            onPointerDown={(e) => sweep(e, d)}
            onPointerMove={(e) => {
              if (!adds || e.pointerType !== 'mouse') return;
              const m = (e.target as HTMLElement).closest('.cal-event') ? -1 : slotAt(e.currentTarget as HTMLElement, e.clientY);
              if (m < 0) hover && setHover(null);
              else if (hover?.day !== d || hover.m !== m) setHover({ day: d, m });
            }}
            onPointerLeave={() => hover && setHover(null)}
            onClick={(e) => {
              if (!adds || draggedJustNow() || (e.target as HTMLElement).closest('.cal-event')) return;
              onSlot(d, slotAt(e.currentTarget as HTMLElement, e.clientY));
            }}
          >
            {working &&
              Array.from({ length: 48 }, (_, i) => i * 30)
                .filter((m) => off(d, m))
                .map((m) => <span key={m} class="cal-off" style={{ top: `calc(${m / 60} * var(--cal-hour))` }} />)}
            {pack(timed, d).map((p) => {
              const key = keyOf(p.it);
              const moving = ghost?.key === key;
              const cl = clash?.get(key);
              return (
                <button
                  type="button"
                  key={key}
                  class={cx('cal-event', moving && 'is-moving', p.it.status === 'cancelled' && 'is-cancelled', p.bottom - p.top < 45 && 'is-short', p.bottom - p.top < 30 && 'is-tiny', cl && 'has-clash')}
                  style={{
                    top: `calc(${p.top / 60} * var(--cal-hour))`,
                    height: `calc(${(p.bottom - p.top) / 60} * var(--cal-hour) - 2px)`,
                    left: `${(p.col / p.cols) * 100}%`,
                    width: `${100 / p.cols}%`,
                    ...paint(coloursOf(p.it, all)),
                  }}
                  onPointerDown={(e) => grab(e, p.it, d, p, false)}
                  onClick={() => !draggedJustNow() && onOpen(p.it)}
                  aria-label={`${titleOf(p.it)}, ${timeText(p.it)}${cl ? `. ${clashWords(cl)}` : ''}`}
                >
                  <span class="cal-event-title">
                    <ItemMark it={p.it} all={all} />
                    {/* The icon stays with the first word: a long one is broken after some of it, not left for a line that is cut off. */}
                    <span class="cal-event-text">{chipTitle(p.it).replace(/^(\P{L}+) /u, '$1\u00a0')}</span>
                    <Signs it={p.it} zones />
                    <ClashSign list={cl} />
                  </span>
                  <span class="cal-event-time num">{timeText(p.it, d)}</span>
                  {p.it.can?.includes('move') && p.bottom < 1440 && <span class="cal-resize" aria-hidden="true" onPointerDown={(e) => grab(e, p.it, d, p, true)} />}
                </button>
              );
            })}
            {ghost && ghost.day === d && <Mark day={d} top={ghost.top} bottom={ghost.bottom} warn={warnOf(ghost.key, instant(d, ghost.top), instant(d, ghost.bottom))} />}
            {!ghost && pend?.day === d && <Mark day={d} top={pend.top} bottom={pend.bottom} warn={warnOf('new', Date.parse(pending!.starts), Date.parse(pending!.ends), pending)} />}
            {!ghost && !pend && hover?.day === d && (
              <span class="cal-hover" style={{ top: `calc(${hover.m / 60} * var(--cal-hour))` }} aria-hidden="true">
                + {clock(instant(d, hover.m))}
              </span>
            )}
            {d === todayIs && (
              <>
                <span class="cal-now" style={{ top: `calc(${minuteOf(now) / 60} * var(--cal-hour))` }} aria-hidden="true" />
                <span class="cal-now-dot" style={{ top: `calc(${minuteOf(now) / 60} * var(--cal-hour))` }} aria-hidden="true" />
              </>
            )}
          </div>
        ))}
      </div>
    </div>
  );
}

/** Where a new event's time lies in the grid: its day, and its minutes there (to the day's end at most). */
export function placeOf(p: { starts: string; ends: string }) {
  const a = Date.parse(p.starts);
  const b = Date.parse(p.ends);
  const day = dayOf(a);
  const top = minuteOf(a);
  return { day, top, bottom: b > a && dayOf(b - 1) === day ? Math.max(top + STEP, minuteOf(b - 1) + 1) : 1440 };
}

/** A new or moved event's time while it is chosen or its sheet is open, with its start and end, and a warn sign with words while it clashes. */
function Mark({ day, top, bottom, warn }: { day: string; top: number; bottom: number; warn: Clash[] }) {
  return (
    <span class={cx('cal-ghost', warn.length > 0 && 'is-warn')} style={{ top: `calc(${top / 60} * var(--cal-hour))`, height: `calc(${(bottom - top) / 60} * var(--cal-hour))` }}>
      {warn.length > 0 && <Icon name="warn" size={12} label={clashWords(warn)} />}
      {clock(instant(day, top))}–{clock(instant(day, bottom))}
    </span>
  );
}

/** The home's day of an instant, for the tab's own use. */
export const homeDay = (at: number) => dayOf(at, zone());
