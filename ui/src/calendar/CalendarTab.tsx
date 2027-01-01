// The Calendar tab (/calendar) and one calendar's page (/calendar/<id>):
// one stream of time items from every calendar the person sees, at their
// level, through one of the views (views.tsx): Upcoming, Day with its week
// strip, Week and Month, and under More options 3 or N days, a work week,
// week numbers, a second time zone and print. The view, its date and the set
// are in the address, so a link opens the same; the last ones and the
// person's sets are kept on the hub (store.ts) and come back on every
// device. Above the view: the row that says what shows, one line that never
// scrolls sideways (the set, the people, each shown or hidden by a tap, and
// the Calendars button, which opens the panel "What to show", show.tsx,
// loaded when first needed), and the one typed field that reads
// "Swimming @Amy Fri 17:00 weekly" into chips before saving (add.tsx,
// loaded when the field is first focused). A tap opens an event's sheet
// (Sheet.tsx, loaded when first opened), and a tap on an empty half hour
// of the time grid a new event's sheet there; a person with no calendar to
// add to is first offered one kept in HomeSM (pages/Calendar.tsx), and the
// sheet opens in it. Synced calendars on screen say
// when they were read, and are read more often while the tab is touched.
// What it shows rarely or only when asked (More views, what a synced
// calendar needs, the pages with no calendar or one no longer there) is
// more.tsx, loaded when first shown. The Kids view (kids.tsx) is a view of
// the tab under its rows; a child whose default it is sees it alone. An event
// that clashes with another of its person's has a warn sign with words in
// the views and its sheet (clash.ts), and adding or moving one says so,
// never stopping the save. A chunk of
// its own: with the calendar's modules it imports and their styles at most
// 60 KB (scripts/size-report.mjs).
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import { useLocation, useSearch } from 'wouter-preact';
import { Avatar } from '../kit/avatar';
import { Icon } from '../kit/icons';
import { Button, IconButton, LinkButton, PageHead, Segmented, SelectField, Spinner, cx } from '../kit/kit';
import { lazyPage, lazyPart } from '../kit/lazy';
import { type Kept, loadWords, read, wordsOf } from '../lists/shop/read';
import { exampleFor } from '../lists/example';
import { usePeople } from '../lists/todo/who';
import type { Person } from '../api/types';
import { people, session } from '../state/system';
import { textLocale } from '../text/format';
import { sameZone } from '../text/zone-names';
import { lang, t } from '../text/t';
import { type Calendar, type TimeItem, cal, isLayer, isSynced } from './api';
import { providerOf } from './words';
import { type Selection, askHost, calendarsOf, isEvery, isNothing, keepLast, keyOf, peopleOf, personOn, sameSelection, selectionOf, setLabel, settings, useCalendars, useItems } from './store';
import { clashes, movedClashes } from './clash';
import { DAY_KEYS, addDays, addMonths, clock, firstDay, homeZone, instant, monthGrid, showIn, startOf, today, weekOfDays, weekStart } from './time';
import { clashWords, dayLong } from './parts';
import { TimeGrid, Upcoming } from './views';
import './items.css';
import './calendar.css';

const Sheet = lazyPart(() => import('./Sheet').then((m) => m.EventSheet));
const Month = lazyPart(() => import('./month').then((m) => m.Month));
const CalendarSettings = lazyPart(() => import('./Settings').then((m) => m.CalendarDialog));
const AddCalendar = lazyPart(() => import('./more').then((m) => m.AddCalendar));
const NewCalendar = lazyPart(() => import('../pages/Calendar').then((m) => m.CalendarDialog));
/** "What to show", loaded when the pointer or the focus first reaches the button that opens it. */
const loadShow = () => import('./show');
/** What a press on a person makes of what shows, loaded when the people are first pointed at. */
const loadChoice = () => import('./choice');
const ShowPanel = lazyPart(() => loadShow().then((m) => m.ShowPanel));
const MoreViews = lazyPart(() => import('./more').then((m) => m.MoreViews));
const Freshness = lazyPart(() => import('./more').then((m) => m.Freshness));
const Away = lazyPart(() => import('./more').then((m) => m.Away));
const WeekStrip = lazyPart(() => import('./strip').then((m) => m.WeekStrip));
const Gone = lazyPage(() => import('./more').then((m) => m.Gone));
const NothingChosen = lazyPart(() => import('./more').then((m) => m.NothingChosen));
const NoneWritable = lazyPart(() => import('./more').then((m) => m.NoneWritable));
const NoCalendars = lazyPage(() => import('./more').then((m) => m.NoCalendars));
const AskHost = lazyPart(() => import('./ask').then((m) => m.AskHost));
const Kids = lazyPage(() => import('./kids').then((m) => m.KidsView));
/** The questions a change asks, loaded with the first change (or the first sheet), which also draws where they show. */
const asker = () => import('./ask');
/** Adding what was typed (add.tsx), loaded when the field is first focused. */
let adding: typeof import('./add') | null = null;
const loadAdding = () => import('./add').then((m) => (adding = m));

/** The views, as the address names them. */
type Name = 'upcoming' | 'day' | 'week' | 'work_week' | 'days' | 'month' | 'kids';
const SIMPLE: ('upcoming' | 'day' | 'week' | 'month')[] = ['upcoming', 'day', 'week', 'month'];
/** How far Upcoming reads at a time, in days, up to the API's 92. */
const AHEAD = 14;

interface Shown {
  name: Name;
  /** Days of an N-day view (2 to 14). */
  n: number;
  date: string;
  set: string;
}

/** The size of screen, for the view it opens with. */
const screen = (): 'phone' | 'tablet' | 'desktop' => (typeof matchMedia === 'undefined' ? 'desktop' : matchMedia('(max-width: 599px)').matches ? 'phone' : matchMedia('(max-width: 1023px)').matches ? 'tablet' : 'desktop');

/** The view kept on the hub, as a view of the tab: the view and the set, never the date (the tab opens on today). */
function fromLast(l: NonNullable<ReturnType<typeof useCalendars>['view']>['last']): Partial<Shown> {
  if (!l) return {};
  const name: Name | undefined = l.layout === 'list' ? 'upcoming' : l.layout === 'day_grid' || l.layout === 'year' ? 'month' : l.layout === 'time_grid' ? (l.span === 1 ? 'day' : l.span === 7 ? 'week' : l.span === 5 ? 'work_week' : 'days') : undefined;
  return { ...(name ? { name } : {}), ...(l.span && name === 'days' ? { n: l.span } : {}), ...(l.set ? { set: l.set } : {}) };
}

const layoutOf = (s: Shown) =>
  s.name === 'upcoming' ? { layout: 'list' as const, span: AHEAD } : s.name === 'month' ? { layout: 'day_grid' as const, span: 31 } : { layout: 'time_grid' as const, span: s.name === 'day' ? 1 : s.name === 'week' ? 7 : s.name === 'work_week' ? 5 : s.n };

/** The view the address asks for, else the one kept, else the default for this screen. */
function useShown(): [Shown, (c: Partial<Shown>) => void] {
  // The default follows the screen's size as it changes (a tablet turned, a window made wider).
  const [, resized] = useState(0);
  useEffect(() => {
    if (typeof matchMedia === 'undefined') return;
    const qs = ['(max-width: 599px)', '(max-width: 1023px)'].map((q) => matchMedia(q));
    const f = () => resized((n) => n + 1);
    for (const q of qs) q.addEventListener('change', f);
    return () => {
      for (const q of qs) q.removeEventListener('change', f);
    };
  }, []);
  const search = useSearch();
  const [loc, go] = useLocation();
  const { view } = useCalendars();
  const q = new URLSearchParams(search);
  const kept = fromLast(view?.last);
  const chosen = view?.settings?.default_view?.[screen()];
  const fallback: Name = view?.settings?.kids ? 'kids' : (chosen ?? (kept.name as Name | undefined) ?? (screen() === 'phone' ? 'upcoming' : 'week'));
  const asked = q.get('view') as Name | null;
  const s: Shown = {
    name: asked && [...SIMPLE, 'work_week', 'days', 'kids'].includes(asked) ? asked : fallback,
    n: Math.min(14, Math.max(2, Number(q.get('days')) || kept.n || 3)),
    date: /^\d{4}-\d{2}-\d{2}$/.test(q.get('date') ?? '') ? q.get('date')! : today(),
    set: q.get('set') ?? kept.set ?? view?.sets[0]?.id ?? 'family',
  };
  const change = (c: Partial<Shown>) => {
    const next = { ...s, ...c };
    const p = new URLSearchParams({ view: next.name, date: next.date, set: next.set, ...(next.name === 'days' ? { days: String(next.n) } : {}) });
    go(`${loc}?${p}`, { replace: true });
    // The view and the set come back on every device; a day browsed to does not.
    if (next.name !== 'kids') keepLast({ ...layoutOf(next), group: 'none', set: next.set });
  };
  return [s, change];
}

/** The first day and the days a view shows. */
function rangeOf(s: Shown, first: number, upTo: number): { from: string; days: string[]; count: number } {
  if (s.name === 'upcoming') return { from: s.date, days: [], count: upTo };
  if (s.name === 'day') return { from: s.date, days: [s.date], count: 1 };
  if (s.name === 'month') {
    const g = monthGrid(s.date, first);
    return { from: g[0]!, days: g, count: g.length };
  }
  if (s.name === 'week' || s.name === 'work_week') {
    const w = weekStart(s.date, first);
    const all = Array.from({ length: 7 }, (_, i) => addDays(w, i));
    const work = settings().working_hours?.days;
    const days = s.name === 'work_week' ? all.filter((d) => (work?.length ? work : ['mon', 'tue', 'wed', 'thu', 'fri']).includes(DAY_KEYS[(new Date(`${d}T12:00:00Z`).getUTCDay() + 6) % 7]!)) : all;
    return { from: w, days, count: 7 };
  }
  const days = Array.from({ length: s.n }, (_, i) => addDays(s.date, i));
  return { from: s.date, days, count: s.n };
}

/** The view's title: the month, or the days it shows, in the person's language. */
function titleOf(s: Shown, r: { from: string; days: string[] }): string {
  const words = (o: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat(textLocale(), { ...o, timeZone: 'UTC' });
  const at = (d: string) => new Date(`${d}T12:00:00Z`);
  if (s.name === 'month') return words({ month: 'long', year: 'numeric' }).format(at(s.date));
  if (s.name === 'day' || s.name === 'upcoming') return dayLong(s.date);
  return words({ day: 'numeric', month: 'short', year: 'numeric' }).formatRange(at(r.days[0]!), at(r.days[r.days.length - 1]!));
}

/** The bar's title: in the Month view the month's name big and its year beside it, else the days shown. */
function Title({ s, r }: { s: Shown; r: { from: string; days: string[] } }) {
  if (s.name !== 'month') return <span class="cal-title-main">{titleOf(s, r)}</span>;
  const parts = new Intl.DateTimeFormat(textLocale(), { month: 'long', year: 'numeric', timeZone: 'UTC' }).formatToParts(new Date(`${s.date}T12:00:00Z`));
  return (
    <>
      {parts.map((p, i) => (
        <span key={i} class={p.type === 'month' ? 'cal-title-main' : p.type === 'year' ? 'cal-title-year' : undefined}>
          {p.value}
        </span>
      ))}
    </>
  );
}

/** A short change of what the body shows, only transform and opacity, none for reduced motion: a later date comes in from
 *  the end, an earlier one from the start, another view rises in. */
function useChange(body: { current: HTMLElement | null }, name: string, date: string) {
  const was = useRef({ name, date });
  useLayoutEffect(() => {
    const el = body.current;
    const before = was.current;
    was.current = { name, date };
    if (!el || typeof el.animate !== 'function' || (before.name === name && before.date === date)) return;
    if (typeof matchMedia !== 'undefined' && matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    const from = before.name !== name ? 'translateY(8px)' : `translateX(${date > before.date ? 16 : -16}px)`;
    el.animate([{ opacity: 0.35, transform: from }, { opacity: 1, transform: 'none' }], { duration: 200, easing: 'cubic-bezier(0.16, 1, 0.3, 1)' });
  }, [name, date]);
}

/** Day types and holiday names of the days shown (`/calendar/days`), for their headings; none read for no days. */
function useDayTypes(from: string, count: number, sel: Selection | null): Map<string, string> {
  const [m, setM] = useState<Map<string, string>>(new Map());
  const key = `${from} ${count} ${sel?.people.join(',') ?? ''}`;
  useEffect(() => {
    if (!count) return;
    let live = true;
    const to = addDays(from, Math.max(0, count - 1));
    cal.days(from, to, undefined, sel?.people.length === 1 ? sel.people : undefined).then(
      (d) => live && setM(new Map(d.days.flatMap((x) => (x.day_type ? [[x.date, x.day_type] as [string, string]] : [])))),
      () => live && setM(new Map()),
    );
    return () => void (live = false);
  }, [key]);
  return m;
}

// ------------------------------------------------------------------ the row of people and calendars

/** The widths the row is laid out by, in pixels, each as wide as it ever gets: the set (0 without one), the Calendars button without its dots, which give way first, one face, and each person's pill with its name. */
export interface RowSizes {
  set: number;
  open: number;
  face: number;
  names: number[];
}
/** The room between the row's parts, and below which width the people may get a line of their own. */
const GAP = 8;
const NARROW = 600;

/**
 * How the row stands in `room` pixels: the people with their names, or, where the names do not all fit, every one by
 * the face alone, and how many of them before the pill that says how many more there are. In a narrow room (a phone)
 * the people may have a line of their own under the set and the button; there are never more than two. `set` is how wide
 * the set is then.
 */
export function fitRow(room: number, z: RowSizes): { names: boolean; two: boolean; show: number; set: number } {
  const n = z.names.length;
  const set = Math.max(0, Math.min(z.set, room - GAP - z.open));
  const beside = room - (set ? set + GAP : 0) - z.open - GAP;
  const named = z.names.reduce((x, w) => x + w + GAP, -GAP);
  const own = room < NARROW ? room : beside;
  const names = !n || named <= own;
  const two = own > beside && n > 0 && (names ? named : n * (z.face + GAP) - GAP) > beside;
  const fit = Math.floor(((two ? room : beside) + GAP) / (z.face + GAP));
  return { names, two, show: names || fit >= n ? n : Math.max(0, fit - 1), set };
}

/** What each person is called in the row: the first name, or the whole one where two have the same. */
function shortNames(who: Person[]): string[] {
  const first = who.map((p) => p.name.split(/\s+/)[0] || p.name);
  return who.map((p, i) => (first.filter((x) => x === first[i]).length > 1 ? p.name : first[i]!));
}

/** The Calendars button's words: up to five dots in the colours of the calendars shown, and how many show once some are hidden. */
function ButtonWords({ colours, n, of }: { colours: string[]; n: number; of: number }) {
  return (
    <>
      <span class="cal-dots" aria-hidden="true">
        {colours.map((c) => (
          <i key={c} style={{ '--cal-c': `var(--cal-${c})` }} />
        ))}
      </span>
      {t('cal.calendars')}
      {n < of && <span class="muted num">{t('cal.n_shown', { n, count: of })}</span>}
      <Icon name="down" size={16} />
    </>
  );
}

/** The row that says what shows, one question on one line that never scrolls: the set, the people, and the Calendars button, which opens "What to show" (show.tsx). */
function SwitchBar({
  all,
  sel,
  set,
  sets,
  changed,
  onSet,
  onSelect,
}: {
  all: Calendar[];
  sel: Selection;
  set: string;
  sets: { id: string; name: string }[];
  /** What shows is other than the set: for now only, until saved. */
  changed: boolean;
  onSet: (id: string) => void;
  onSelect: (s: Selection) => void;
}) {
  const [open, setOpen] = useState(false);
  const bar = useRef<HTMLDivElement>(null);
  const ruler = useRef<HTMLDivElement>(null);
  const [fit, setFit] = useState({ names: true, two: false, show: 99, set: 150 });
  const shown = calendarsOf(sel, all);
  // A face and a name for each: whom the reader is not told of (a visitor of the home learns nobody) has none, and their calendars stand in the panel.
  const who = peopleOf(all).flatMap((id) => people.value?.find((x) => x.id === id) ?? []);
  const names = shortNames(who);
  const withSet = sets.length > 1 || changed;
  // The row measures itself: the room it has, and its parts at their widest in a line nobody sees.
  useLayoutEffect(() => {
    const el = bar.current;
    const r = ruler.current;
    if (!el || !r || typeof ResizeObserver === 'undefined') return;
    const read = () => {
      const wide = (x: Node | null) => Math.ceil((x as HTMLElement).getBoundingClientRect().width);
      const [set, button, face, ...pills] = [...r.childNodes];
      setFit(fitRow(el.clientWidth, { set: withSet ? wide(set!) : 0, open: wide(button!) - wide(button!.firstChild), face: wide(face!), names: pills.map(wide) }));
    };
    read();
    const ro = new ResizeObserver(read);
    ro.observe(el);
    ro.observe(r);
    return () => ro.disconnect();
  }, [withSet, who.length]);
  // What shows by the last press, so that two quick ones both count.
  const now = useRef(sel);
  now.current = sel;
  const press = (p: string) => void loadChoice().then((m) => onSelect((now.current = m.withPerson(now.current, p, !personOn(now.current, p, all), all, who.map((x) => x.id)))));
  const more = who.length - fit.show;
  const opens = { type: 'button', 'aria-haspopup': 'dialog', 'aria-expanded': open, onPointerEnter: loadShow, onFocus: loadShow, onClick: () => setOpen(true) } as const;
  const choose = withSet && (
    <div class="cal-sets" key="set">
      <SelectField label={t('cal.what_shows')} hideLabel value={changed ? '' : set} onValue={onSet} options={[...(changed ? [{ value: '', label: t('cal.views_custom') }] : []), ...sets.map((s) => ({ value: s.id, label: setLabel(s) }))]} />
    </div>
  );
  const faces = who.length > 0 && (
    <div class="cal-people" key="people" onPointerEnter={loadChoice} onFocusCapture={loadChoice}>
      {who.slice(0, fit.show).map((p, i) => {
        const on = personOn(sel, p.id, all);
        return (
          <button type="button" key={p.id} class={cx('cal-person', on && 'is-on', !fit.names && 'is-face')} aria-pressed={on} onClick={() => press(p.id)} title={p.name}>
            <span class="cal-face">
              <Avatar id={p.id} name={p.name} colour={p.colour} status={false} />
              {!on && <Icon name="eyeoff" size={12} />}
            </span>
            <span class={fit.names ? undefined : 'visually-hidden'}>{names[i]}</span>
          </button>
        );
      })}
      {more > 0 && (
        <button {...opens} class="cal-person cal-rest num" aria-label={t('cal.more_n', { count: more })}>
          +{more}
        </button>
      )}
    </div>
  );
  const button = (
    <button {...opens} class="cal-open" key="open">
      <ButtonWords colours={[...new Set(shown.map((c) => c.colour ?? 'slate'))].slice(0, 5)} n={shown.length} of={all.length} />
    </button>
  );
  return (
    <>
      <div class={cx('cal-switch', fit.two && 'cal-two')} role="group" aria-label={t('cal.switch')} ref={bar} style={{ '--cal-set': `${fit.set}px` }}>
        {fit.two ? [choose, button, faces] : [choose, faces, button]}
        <div class="cal-ruler" aria-hidden="true">
          <div ref={ruler}>
            <span class="cal-ruler-set">
              {[t('cal.views_custom'), ...sets.map(setLabel)].map((x) => (
                <span key={x}>{x}</span>
              ))}
            </span>
            <span class="cal-open">
              <ButtonWords colours={['1', '2', '3', '4', '5']} n={all.length} of={all.length + 1} />
            </span>
            {['', ...names].map((n, i) => (
              <span key={i} class={cx('cal-person', !i && 'is-face')}>
                <span class="avatar" />
                {n}
              </span>
            ))}
          </div>
        </div>
      </div>
      {open && (
        <ShowPanel
          all={all}
          who={who}
          sel={sel}
          set={set}
          changed={changed}
          onPerson={press}
          onSelect={onSelect}
          onSet={onSet}
          onClose={() => setOpen(false)}
        />
      )}
    </>
  );
}

// ------------------------------------------------------------------ adding

/** A new event's draft for the sheet: where and when it starts. */
export interface Draft {
  calendar: string;
  starts: string;
  ends: string;
  all_day: boolean;
  title?: string;
  people?: string[];
  repeat?: string;
  reminders?: number[];
  icon?: string;
  star?: boolean;
  lists?: string[];
}

/** Where a new event goes: the person's choice, else the last one used, else the first they may add to. */
export function targetOf(all: Calendar[], last?: string): Calendar | undefined {
  const can = all.filter((c) => c.writable && !isLayer(c.id));
  const want = settings().calendar ?? last;
  return can.find((c) => c.id === want) ?? can.find((c) => c.source === 'homesm') ?? can[0];
}

/** The one typed field: what it reads shows as chips (add.tsx), each dropped with a tap, before Enter adds it. */
function AddBar({ all, day, onDraft }: { all: Calendar[]; day: string; onDraft: (d: Draft, done: () => void) => void }) {
  const { view } = useCalendars();
  const folks = usePeople();
  const [text, setText] = useState('');
  const [kept, setKept] = useState<Kept>({});
  const [, setReady] = useState(0);
  const [busy, setBusy] = useState(false);
  const target = targetOf(all, view?.last?.calendar);
  const [into, setInto] = useState<string | undefined>(undefined);
  const can = all.filter((c) => c.writable && !isLayer(c.id));
  const r = read(text, { words: wordsOf(lang.value), people: folks, kept, calendar: true });
  // "@Mia" names someone with a calendar made for them: it goes there.
  const forThem = r.people?.length === 1 ? can.find((c) => c.people?.includes(r.people![0]!.id)) : undefined;
  const where = all.find((c) => c.id === (into ?? forThem?.id ?? target?.id));
  if (!where) return null;
  const add = async () => {
    if (!r.text.trim() || busy) return;
    const { addTyped } = await loadAdding();
    if (!(await addTyped(r, day, where, setBusy))) return;
    setText('');
    setKept({});
  };
  const Reads = adding?.Reads;
  return (
    <form
      class="cal-add"
      onSubmit={(e) => {
        e.preventDefault();
        void add();
      }}
    >
      <div class="cal-add-row">
        <input
          class="input cal-add-input"
          aria-label={t('cal.add_label')}
          value={text}
          onInput={(e) => setText((e.target as HTMLInputElement).value)}
          maxLength={200}
          placeholder={exampleFor('cal.add_hint')}
          enterKeyHint="done"
          onFocus={() => {
            void loadWords(lang.value).then(() => setReady((x) => x + 1));
            void loadAdding().then(
              (m) => {
                setReady((x) => x + 1);
                void m.readLists().then(() => setReady((x) => x + 1));
              },
              () => undefined,
            );
          }}
        />
        {can.length > 1 && <SelectField label={t('cal.into')} hideLabel value={where.id} onValue={setInto} options={can.map((c) => ({ value: c.id, label: c.name }))} />}
        <IconButton icon="plus" label={t('cal.event_add')} type="submit" disabled={!r.text.trim() || busy} />
        <IconButton
          icon="pencil"
          label={t('cal.event_more')}
          onClick={() =>
            void loadAdding().then((m) =>
              // Once the sheet has saved it, the field is empty again, so that Enter adds no second one.
              onDraft(m.draftOf(r, day, where.id), () => {
                setText('');
                setKept({});
              }),
            )
          }
        />
      </div>
      {Reads && text.trim() && <Reads r={r} kept={kept} onKept={setKept} into={can.length > 1 ? where.name : undefined} day={day} where={where} />}
    </form>
  );
}

// ------------------------------------------------------------------ the page

/** Synced calendars on screen: when they were read, what needs doing, and Sync now. */

export function CalendarPage({ params }: { params: { id?: string } }) {
  const { all, view } = useCalendars();
  usePeople();
  const [s, change] = useShown();
  const [open, setOpen] = useState<TimeItem | Draft | null>(null);
  /** What the typed field does once the sheet it opened has saved: it empties. */
  const [typedDone, setTypedDone] = useState<(() => void) | null>(null);
  const [settingsOf, setSettingsOf] = useState<Calendar | null>(null);
  const [ahead, setAhead] = useState(AHEAD);
  const [more, setMore] = useState(false);
  const [adding, setAdding] = useState(false);
  // A tap on empty time by a person with no calendar to add to: where, while a calendar is made first.
  const [firstFor, setFirstFor] = useState<{ day: string; from: number; to?: number } | null>(null);
  // Away, with "show times where I am": the device's zone, until the person asks for the home's.
  const [homeTime, setHomeTime] = useState(false);
  const device = Intl.DateTimeFormat().resolvedOptions().timeZone;
  const away = !!view?.settings?.times_where_i_am && !sameZone(device, homeZone());
  showIn(away && !homeTime ? device : '');
  useEffect(() => () => showIn(''), []);
  const one = params.id ? all?.find((c) => c.id === params.id) : undefined;
  const set = view?.sets.find((x) => x.id === s.set) ?? view?.sets[0];
  // People and calendars switched show something for now, on this device, and
  // leave the saved set as it is until the person saves it.
  const [passing, setPassing] = useState<Selection | null>(null);
  useEffect(() => setPassing(null), [set?.id]);
  const sel: Selection | null = !all || !view ? null : params.id ? { calendars: [params.id], people: [] } : (passing ?? selectionOf(set));
  const first = firstDay();
  const r = rangeOf(s, first, ahead);
  const from = startOf(r.from);
  const to = startOf(addDays(r.from, r.count));
  // The Kids view reads its own days.
  const kids = s.name === 'kids' && !params.id;
  const read = useItems(from, to, kids ? null : sel);
  // Clashes among the items read, once per read (cancelled and declined ones count for none).
  const clash = useMemo(() => clashes(read.items ?? [], all ?? []), [read.items, all]);
  const types = useDayTypes(r.from, kids ? 0 : r.count, sel);
  // A link to one event (a list's "For:", `&open=<occurrence>&calendar=`): its sheet opens once its day is read.
  const asked = new URLSearchParams(useSearch());
  const wanted = asked.get('open');
  const openedRef = useRef<string | null>(null);
  useEffect(() => {
    if (!wanted || openedRef.current === wanted || !read.items) return;
    const it = read.items.find((x) => x.occurrence === wanted && (!asked.get('calendar') || x.calendar === asked.get('calendar')));
    if (!it) return;
    openedRef.current = wanted;
    setOpen(it);
  }, [wanted, read.items]);
  const shown = useMemo(() => (all && sel ? calendarsOf(sel, all) : []), [all, sel?.calendars.join(), sel?.people.join(), sel?.without?.join(), sel?.nothing]);
  useEffect(() => setAhead(AHEAD), [s.date, s.name]);
  const body = useRef<HTMLDivElement>(null);
  useChange(body, s.name, s.date);
  if (!all || !view) return <div class="page" aria-busy="true"><Spinner /></div>;
  if (params.id && !one) return <Gone />;
  if (!all.length) return <NoCalendars adding={adding} setAdding={setAdding} />;
  // A child whose default is the Kids view sees it alone; anyone else keeps the tab's rows above it.
  const me = people.value?.find((x) => x.id === session.value?.person.id);
  if (kids && view.settings?.kids && (!people.value || me?.child)) return <Kids all={all} onAll={() => change({ name: 'week' })} />;
  const items = (read.items ?? []).filter((it) => (it.status !== 'cancelled' || view.settings?.show_cancelled) && (!it.declined || view.settings?.show_declined));
  const step = (n: number) => {
    const d = s.name === 'month' ? addMonths(s.date, n) : s.name === 'day' || s.name === 'upcoming' ? addDays(s.date, n) : s.name === 'days' ? addDays(s.date, n * s.n) : addDays(s.date, n * 7);
    change({ date: d });
  };
  /** A new event at a time of the grid: to where it was let go, else as long as the person's new events last. */
  const draftAt = (calendar: string, day: string, fromM: number, toM?: number): Draft => {
    const a = instant(day, fromM);
    const b = toM !== undefined ? instant(day, toM) : a + (settings().event_minutes ?? 60) * 60_000;
    return { calendar, starts: new Date(a).toISOString(), ends: new Date(b).toISOString(), all_day: false };
  };
  const slot = (day: string, fromM: number, toM?: number) => {
    const target = one ?? targetOf(all, view.last?.calendar);
    if (target?.writable) setOpen(draftAt(target.id, day, fromM, toM));
    else if (!one) setFirstFor({ day, from: fromM, to: toM });
  };
  /** The calendar made for a tap: shown now if the set leaves it out, and the event's sheet opens in it. */
  const made = (id: string, at: { day: string; from: number; to?: number }) => {
    const cur = passing ?? selectionOf(set);
    if (!isEvery(cur) && !cur.calendars.includes(id)) setPassing({ ...cur, nothing: false, calendars: [...cur.calendars, id] });
    setOpen(draftAt(id, at.day, at.from, at.to));
  };
  const move = (it: TimeItem, starts: number, ends: number) => {
    const c = all.find((x) => x.id === it.calendar);
    // "Moved" says what the new time clashes with among the items shown.
    const near = movedClashes(items, all, it, starts, ends);
    if (c) void asker().then((m) => m.moveTo(it, c, starts, ends, near.length ? clashWords(near) : undefined));
  };
  const select = (x: Selection) => setPassing(sameSelection(x, selectionOf(set)) ? null : x);
  const none = !!sel && isNothing(sel, all);
  const views = [
    ...SIMPLE.map((v) => ({ value: v, label: t(`cal.view_${v}`) })),
    ...((SIMPLE as Name[]).includes(s.name) ? [] : [{ value: s.name, label: s.name === 'days' ? t('cal.view_n_days', { count: s.n }) : kids ? t('kids.view') : t('cal.view_work_week') }]),
  ];
  const settingsLink = one ? (
    <IconButton icon="sliders" label={t('cal.settings_one')} variant="ghost" onClick={() => setSettingsOf(one)} />
  ) : (
    <>
      <IconButton icon="plus" label={t('cal.new')} variant="ghost" onClick={() => setAdding(true)} />
      <LinkButton href="/settings/calendar" icon="sliders" variant="ghost" size="sm">
        {t('settings.calendar')}
      </LinkButton>
    </>
  );
  return (
    <div class={cx('page', 'cal-page', `is-${s.name}`)}>
      <PageHead title={one ? one.name : t('nav.calendar')} back={one ? '/calendar' : undefined} sub={one ? `${providerOf(one)}${one.level !== 'full' ? ` · ${t(`cal.level_${one.level ?? 'full'}` as 'cal.level_busy')}` : ''}` : undefined} actions={settingsLink} />
      <div class="cal-bar">
        {/* The Kids view goes from day to day and week to week by itself. */}
        {!kids && (
          <div class="cluster cal-nav">
            <IconButton icon="left" label={t('cal.earlier')} onClick={() => step(-1)} />
            <Button size="sm" onClick={() => change({ date: today() })}>
              {t('cal.today')}
            </Button>
            <IconButton icon="right" label={t('cal.later')} onClick={() => step(1)} />
            <h2 class={cx('cal-title', `is-${s.name}`)} aria-live="polite">
              <Title s={s} r={r} />
              {view.settings?.week_numbers && s.name !== 'month' && s.name !== 'upcoming' && <span class="cal-week muted"> · {t('cal.week_n', { n: weekOfDays(r.days) })}</span>}
            </h2>
          </div>
        )}
        <div class="cluster">
          <Segmented label={t('cal.view')} value={s.name} options={views} onChange={(v) => change({ name: v as Name })} />
          <IconButton icon="more" label={t('cal.more_views')} aria-expanded={more} onClick={() => setMore(!more)} />
        </div>
      </div>
      {more && <MoreViews n={s.n} weekNumbers={view.settings?.week_numbers} onChange={change} />}
      {!one && set && (
        <SwitchBar
          all={all}
          sel={passing ?? selectionOf(set)}
          set={set.id}
          sets={view.sets}
          changed={!!passing}
          onSet={(id) => {
            // The set shown now, chosen again, puts it back as it was saved.
            setPassing(null);
            change({ set: id });
          }}
          onSelect={select}
        />
      )}
      {(one ? [one] : shown).some(isSynced) && <Freshness shown={one ? [one] : shown} />}
      {(one ? one.writable : all.some((c) => c.writable)) ? <AddBar
          all={one ? [one] : all}
          day={s.name === 'upcoming' ? today() : s.date}
          onDraft={(d, done) => {
            setOpen(d);
            setTypedDone(() => done);
          }}
        /> : (
        <NoneWritable onNew={one ? undefined : () => setAdding(true)} />
      )}
      {away && <Away zone={device} home={homeTime} onHome={setHomeTime} />}
      {!kids && read.failed && <p class="field-error" role="alert">{t('cal.read_failed')}</p>}
      {!kids && read.more && <p class="muted small">{t('cal.too_many')}</p>}
      {none && <NothingChosen onAll={() => select({ calendars: [], people: [] })} />}
      {kids ? (
        <Kids all={all} sel={sel ?? undefined} />
      ) : (
      <div class={cx('cal-body', none && 'is-none')} aria-busy={read.items === null} ref={body}>
        {read.items === null ? (
          <Spinner label={t('common.loading')} />
        ) : s.name === 'upcoming' ? !none && (
          <>
            <Upcoming items={items} all={all} onOpen={setOpen} from={s.date} days={ahead} types={types} clash={clash} />
            {ahead < 92 && (
              <Button variant="ghost" onClick={() => setAhead(Math.min(92, ahead + AHEAD))}>
                {t('cal.show_more')}
              </Button>
            )}
          </>
        ) : s.name === 'month' ? (
          <Month items={items} all={all} clash={clash} onOpen={setOpen} date={s.date} first={first} weekNumbers={view.settings?.week_numbers} types={types} onDay={(d) => change({ name: 'day', date: d })} onDate={(d) => change({ date: d })} />
        ) : (
          <>
            {s.name === 'day' && <WeekStrip day={s.date} first={first} onDay={(d) => change({ date: d })} />}
            <TimeGrid
              days={r.days}
              items={items}
              all={all}
              onOpen={setOpen}
              onSlot={slot}
              adds={one ? !!one.writable : true}
              pending={open && !('occurrence' in open) && !open.all_day ? open : undefined}
              target={(one ?? targetOf(all, view.last?.calendar))?.id}
              clash={clash}
              onMove={move}
              working={view.settings?.working_hours}
              second={view.settings?.second_zone}
              weekNumbers={view.settings?.week_numbers}
              types={types}
            />
          </>
        )}
      </div>
      )}
      {open && (
        <Sheet
          item={'occurrence' in open ? open : undefined}
          draft={'occurrence' in open ? undefined : open}
          all={all}
          clashes={'occurrence' in open ? clash.get(keyOf(open)) : undefined}
          onSaved={() => typedDone?.()}
          onClose={() => {
            setOpen(null);
            setTypedDone(null);
          }}
        />
      )}
      {settingsOf && <CalendarSettings calendar={settingsOf} onClose={() => setSettingsOf(null)} />}
      {adding && <AddCalendar onClose={() => setAdding(false)} />}
      {firstFor && (
        <NewCalendar
          description={t('cal.first_calendar', { when: `${dayLong(firstFor.day)}, ${clock(instant(firstFor.day, firstFor.from))}` })}
          onClose={() => setFirstFor(null)}
          onMade={(id) => made(id, firstFor)}
        />
      )}
      {askHost.value && <AskHost />}
    </div>
  );
}

