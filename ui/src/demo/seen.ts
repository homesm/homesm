// The demo's tour as this browser remembers it (demo/Tour.tsx shows it): whether it shows and how, the
// stops seen and the one shown now. Closed once, it stays closed in this browser until "Look around" in
// the demo's banner opens it again. A part of the first load, since the banner stands on every page; the
// tour itself is loaded when it shows. The greeting shows once, on the first page of the first visit.
import { signal } from '@preact/signals';

/** `hello`: the first visit's small card; `as`: what is different for the person looked as from now on; `stops`: every stop in the panel; `stop`: the stop shown now, small. */
export type TourView = 'hello' | 'as' | 'stops' | 'stop' | 'closed';
export interface TourState {
  view: TourView;
  /** The stops visited, each as `<person looked as>/<stop>`: another person's pages are to be seen anew. */
  seen: string[];
  /** The stop shown now. */
  at?: string;
}

const KEY = 'homesm.demo.tour';
const VIEWS: TourView[] = ['hello', 'as', 'stops', 'stop', 'closed'];
/** The most stops remembered: every stop for every person a demo offers. */
const MOST_SEEN = 100;

/** Whether the panel stands beside the page (tour.css): where it would cover the page it shows only when asked for. */
export const beside = () => matchMedia('(min-width: 1200px)').matches;
/** What stays when the panel gives way to the page: the stop shown now, or nothing. */
export const small = (at?: string): TourView => (at ? 'stop' : 'closed');

function read(): TourState {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? 'null') as Partial<TourState> | null;
    if (v && VIEWS.includes(v.view as TourView)) {
      const at = typeof v.at === 'string' ? v.at : undefined;
      const seen = Array.isArray(v.seen) ? v.seen.filter((x) => typeof x === 'string').slice(0, MOST_SEEN) : [];
      return { view: v.view === 'stops' && !beside() ? small(at) : v.view!, seen, ...(at ? { at } : {}) };
    }
  } catch {
    /* storage may be off: the tour greets again */
  }
  return { view: 'hello', seen: [] };
}

export const tour = signal<TourState>(read());

function keep(s: TourState) {
  try {
    localStorage.setItem(KEY, JSON.stringify(s));
  } catch {
    /* it lasts while the page is open */
  }
}

/** Changes the tour and keeps it in this browser. */
export function setTour(next: Partial<TourState>) {
  tour.value = { ...tour.peek(), ...next };
  keep(tour.peek());
}

/** The greeting has shown: it stays on this page, and the next page load starts without it. */
export const greeted = () => keep({ ...tour.peek(), view: 'closed' });
