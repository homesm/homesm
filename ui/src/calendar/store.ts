// What the Calendar tab, the agenda card and a wall panel's board share: the
// calendars the person sees (`GET /calendars`, again when the topic
// `calendar` says the list changed), the person's view kept on the hub
// (`/calendar/view`: their sets, their last view, their settings; saved a
// moment after a change, the last view at most once a minute, so that it
// comes back on every device they use; never before it was read, as what
// shows then is only the defaults), the people calendars belong to, what
// a selection means and the items of one range, read again when the topic
// says something in it changed.
import family from 'virtual:homesm-texts/every/cal.set_family';
import me from 'virtual:homesm-texts/every/cal.set_me';
import { signal } from '@preact/signals';
import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { onTopic, useTopics } from '../state/live';
import { errorText } from '../state/errors';
import { loadPeople, session } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import { cal, type CalSet, type Calendar, type CalendarTopic, type Last, type TimeItem, type View, type ViewSettings } from './api';

export const calendars = signal<Calendar[] | null>(null);
/** Whether the questions a change asks are loaded (ask.tsx): the tab then draws where they show. */
export const askHost = signal(false);
export const view = signal<View | null>(null);

/** The colours a calendar with none chosen is drawn in, one by its id, the same every time. */
const PALETTE = ['blue', 'green', 'orange', 'violet', 'teal', 'pink', 'amber', 'indigo', 'red', 'olive', 'brown', 'slate'] as const;
/** A calendar as it is shown: a holiday layer named in words ("Holidays · Bavaria", a region's own school layer "School holidays · Bavaria"), one with no colour chosen in a colour of its own. */
const shown = (c: Calendar): Calendar => ({
  ...c,
  name: c.source === 'holidays' ? t(c.school ? 'cal.school_layer' : 'cal.layer', { name: c.name }) : c.name,
  colour: c.colour ?? PALETTE[[...c.id].reduce((h, x) => (h * 31 + x.charCodeAt(0)) % 9973, 7) % 12],
});

let listRead: Promise<void> | null = null;
/** Reads the calendars again (or for the first time); a set that names a holiday layer the home no longer has is read again, as the hub moved it. */
export function readCalendars(force = false): Promise<void> {
  if (listRead && !force) return listRead;
  listRead = cal.calendars().then(
    (l) => {
      calendars.value = l.map(shown);
      if (view.peek()?.sets.some((s) => s.calendars.some((c) => c.startsWith('holidays:') && !l.some((x) => x.id === c)))) void readView(true);
    },
    () => void (calendars.value = calendars.peek() ?? []),
  );
  return listRead;
}

/** The defaults a person who never saved a view has, as the core gives them, for a core that does not answer. */
function defaults(): View {
  const me = session.peek()?.person.id;
  return {
    format: 1,
    sets: [{ id: 'family', name: t('cal.set_family'), calendars: [] }, ...(me ? [{ id: 'me', name: t('cal.set_me'), calendars: [], people: [me] }] : [])],
  };
}

type Change = (v: View) => View;
/** Whether the hub's view was read: until then the defaults show, which are never saved. */
let known = false;
let why: unknown;
/** The changes not sent yet, made on what the hub answers meanwhile too. */
let unsent: Change[] = [];
const take = (v: View) => void (view.value = unsent.reduce((x, f) => f(x), v));

let viewRead: Promise<void> | null = null;
/** Reads the person's view, once; one that failed is read again when next asked for. */
export function readView(force = false): Promise<void> {
  if (viewRead && !force) return viewRead;
  return (viewRead = cal.view().then(
    (v) => {
      known = true;
      take(v);
    },
    (e) => {
      why = e;
      viewRead = null;
      view.value = view.peek() ?? defaults();
    },
  ));
}

/** The person's settings, with what is left out as the contract says. */
export const settings = (): ViewSettings => view.value?.settings ?? {};

let saveTimer: ReturnType<typeof setTimeout> | undefined;
let lastSent = 0;
/** How long a change of the view waits before it is saved; the last view is sent at most once a minute. */
const SAVE_AFTER = 1500;
const LAST_EVERY = 60_000;

/** Changes the person's view and saves it on the hub shortly: sets and settings after a moment, the last view at most once a minute. */
export function setView(change: Change, onlyLast = false) {
  unsent.push(change);
  view.value = change(view.peek() ?? defaults());
  clearTimeout(saveTimer);
  const wait = onlyLast ? Math.max(SAVE_AFTER, LAST_EVERY - (Date.now() - lastSent)) : SAVE_AFTER;
  saveTimer = setTimeout(async () => {
    // A set or setting not kept is said; a last view not kept is sent again with the next.
    const not = (e: unknown) => void (!onlyLast && toast({ tone: 'warn', text: errorText(e) }));
    if (!known) await readView();
    if (!known) return not(why);
    lastSent = Date.now();
    unsent = [];
    cal.putView(view.peek()!).then(take, not);
  }, wait);
}

/** Keeps the last view shown: its layout, span, date and set. */
export function keepLast(last: Last) {
  const was = view.peek()?.last;
  if (was && was.layout === last.layout && was.span === last.span && was.date === last.date && was.set === last.set && was.group === last.group) return;
  setView((v) => ({ ...v, last }), true);
}

// ------------------------------------------------------------------ sets

/**
 * What shows: its calendars and its people's (both empty, every calendar the
 * person sees), without the events of the people hidden, or nothing.
 */
export interface Selection {
  calendars: string[];
  people: string[];
  without?: string[];
  nothing?: boolean;
}
export const selectionOf = (s: CalSet | undefined): Selection => ({ calendars: s?.calendars ?? [], people: s?.people ?? [], without: s?.without, nothing: s?.nothing });
/** Whether it shows every calendar, those added later too. */
export const isEvery = (s: Selection) => !s.calendars.length && !s.people.length && !s.nothing;
/** Its people who are not hidden. */
export const activeOf = (s: Selection) => s.people.filter((p) => !s.without?.includes(p));

/** Whose a calendar is in the tab: the people it is for when it names some (a child's calendar is the child's, not its owner's), else its owner. */
export const whose = (c: Calendar): string[] => (c.people?.length ? c.people : c.owner && c.owner !== 'home' ? [c.owner] : []);

/** The default sets' names as the core writes them, in each of the page's languages: shown in the page's own language, so a name first written in English reads in German too; a name the person gave is shown as it is. */
const DEFAULT_SETS: Record<string, string[]> = { family, me };
export const setLabel = (s: { id: string; name: string }): string =>
  DEFAULT_SETS[s.id]?.includes(s.name) ? (s.id === 'family' ? t('cal.set_family') : t('cal.set_me')) : s.name;

/** The one person a calendar is for alone, when there is one. */
export const soleOf = (c: Calendar): string | undefined => (whose(c).length === 1 ? whose(c)[0] : undefined);

/** Whether two selections show the same. */
export const sameSelection = (a: Selection, b: Selection) => {
  const of = (s: Selection) => [s.calendars, s.people, [...(s.without ?? [])].sort(), !!s.nothing].join(';');
  return of(a) === of(b);
};

/** The calendars a selection names: its own and its people's; every calendar when it names neither. */
export function namedOf(s: Selection, all: Calendar[]): Calendar[] {
  if (isEvery(s)) return all;
  const people = activeOf(s);
  return all.filter((c) => s.calendars.includes(c.id) || whose(c).some((p) => people.includes(p)));
}

/** The calendars a selection shows: those it names, without the ones of a hidden person alone. */
export const calendarsOf = (s: Selection, all: Calendar[]): Calendar[] => namedOf(s, all).filter((c) => !s.without?.includes(soleOf(c) ?? ''));

/** Whether a person's switch is on: they are not hidden, and some calendar shown may hold their events. */
export const personOn = (s: Selection, p: string, all: Calendar[]): boolean =>
  !s.without?.includes(p) && (isEvery(s) || s.people.includes(p) || namedOf(s, all).some((c) => c.source !== 'holidays' && (!whose(c).length || whose(c).includes(p))));

/** Whom an item is for: those it names (at `full` only), else those its calendar is for. */
export function whomOf(it: TimeItem, all: Calendar[] | null): string[] {
  const c = all?.find((x) => x.id === it.calendar);
  return it.detail === 'full' && it.people?.length ? it.people : c ? whose(c) : [];
}

/** The item with the face of the first person switched on, else of one its calendar alone was chosen without, never of one hidden. */
function withFace(it: TimeItem, off: string[], s: Selection, all: Calendar[]): TimeItem {
  const whom = whomOf(it, all);
  const face = whom.find((p) => !off.includes(p)) ?? whom.find((p) => !s.without?.includes(p)) ?? null;
  return face === (whom[0] ?? null) ? it : { ...it, face };
}

/** Whether everything is switched off, person by person and calendar by calendar. */
export const isNothing = (s: Selection, all: Calendar[]) => !calendarsOf(s, all).length && !activeOf(s).length;

/**
 * Whether an item is for hidden people alone, and so does not show: for those
 * it names, else for the one person each calendar that holds it is for alone.
 * One that names nobody in a calendar of the home or of several people stays.
 */
export function isHidden(it: TimeItem, s: Selection, all: Calendar[]): boolean {
  const without = s.without ?? [];
  if (it.detail === 'full' && it.people?.length) return it.people.every((p) => without.includes(p));
  const held = namedOf(s, all).filter((c) => c.id === it.calendar || it.also_in?.includes(c.id));
  return held.length > 0 && held.every((c) => without.includes(soleOf(c) ?? ''));
}

/** The people whose calendars there are (those they are for, else their owners), in the order they come. */
export function peopleOf(all: Calendar[]): string[] {
  const out: string[] = [];
  for (const c of all) for (const p of whose(c)) if (!out.includes(p)) out.push(p);
  return out;
}

// ------------------------------------------------------------------ items

/** An item's colour: its own, else its calendar's. */
export const colourOf = (it: Pick<TimeItem, 'colour' | 'calendar'>, all: Calendar[] | null) => it.colour ?? all?.find((c) => c.id === it.calendar)?.colour ?? 'slate';

/** One item's key in a list: its calendar and occurrence. */
export const keyOf = (it: TimeItem) => `${it.calendar}|${it.occurrence}`;

export interface Read {
  items: TimeItem[] | null;
  more: boolean;
  failed: boolean;
}

/**
 * The items of a range for a selection, read when shown and again when the
 * topic `calendar` says something in that range changed in one of its
 * calendars, or that the list changed: a set's calendars and its people's
 * items are read apart and joined, each item once, and those for hidden
 * people alone are left out, the others with the face of one who is on.
 * `items` is null while the first read is on its way.
 */
export function useItems(from: number, to: number, sel: Selection | null, layers?: string): Read {
  useTopics('calendar');
  const [state, setState] = useState<Read>({ items: null, more: false, failed: false });
  const active = sel ? activeOf(sel) : [];
  const all = calendars.value;
  // Everything switched off: nothing to read, and nothing shows.
  const none = !!sel && !!all && isNothing(sel, all);
  const key = sel && !none ? [from, to, sel.calendars.join(','), active.join(','), layers ?? ''].join(' ') : '';
  const asked = useRef(0);
  useEffect(() => {
    if (!sel || none) return;
    let live = true;
    const ids = sel.calendars;
    const people = active;
    const read = () => {
      const n = ++asked.current;
      const f = new Date(from).toISOString();
      const to2 = new Date(to).toISOString();
      Promise.all([
        ids.length || !people.length ? cal.items(f, to2, ids.length ? ids : undefined, undefined, layers) : Promise.resolve(null),
        people.length ? cal.items(f, to2, undefined, people, layers) : Promise.resolve(null),
      ]).then(
        ([a, b]) => {
          if (!live || n !== asked.current) return;
          const seen = new Set<string>();
          const out: TimeItem[] = [];
          for (const it of [...(a?.items ?? []), ...(b?.items ?? [])]) {
            if (seen.has(keyOf(it))) continue;
            seen.add(keyOf(it));
            out.push(it);
          }
          if (a && b) out.sort((x, y) => Date.parse(x.starts) - Date.parse(y.starts));
          setState({ items: out, more: !!(a?.more || b?.more), failed: false });
        },
        () => {
          if (live && n === asked.current) setState((s) => ({ ...s, items: s.items ?? [], failed: true }));
        },
      );
    };
    read();
    const off = onTopic('calendar', (m) => {
      if (m.type !== 'changed') return;
      const d = (m.data ?? {}) as CalendarTopic;
      // A reminder changes nothing: the board shows it from what it holds.
      if (d.reminder) return;
      if (d.list) {
        void readCalendars(true);
        read();
        return;
      }
      // Every calendar, or a person's items: any calendar may hold them.
      const hits = !d.calendars || !ids.length || people.length > 0 || d.calendars.some((c) => ids.includes(c));
      const inRange = !d.from || !d.to || (Date.parse(d.from) < to && Date.parse(d.to) > from);
      if (hits && inRange) read();
    });
    return () => {
      live = false;
      off();
    };
  }, [key]);
  const off = sel && all ? peopleOf(all).filter((p) => !personOn(sel, p, all)) : [];
  const items = useMemo(
    () => (none ? [] : off.length ? (state.items?.filter((it) => !isHidden(it, sel!, all!)).map((it) => withFace(it, off, sel!, all!)) ?? null) : state.items),
    [state.items, key, off.join(), sel?.without?.join(), all],
  );
  return none ? { items, more: false, failed: false } : { ...state, items };
}

/** The calendars list and the view, read once while a calendar is shown; the list again when the topic says it changed. */
export function useCalendars(): { all: Calendar[] | null; view: View | null } {
  useTopics('calendar');
  useEffect(() => {
    void readCalendars();
    void readView();
    void loadPeople();
    return onTopic('calendar', (m) => {
      if (m.type === 'changed' && (m.data as CalendarTopic | null)?.list) void readCalendars(true);
    });
  }, []);
  return { all: calendars.value, view: view.value };
}

// ------------------------------------------------------------------ watching
