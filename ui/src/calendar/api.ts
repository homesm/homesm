// The calendars' part of the API (docs/contracts/api.md, "Calendars") that
// shows them, shared by the Calendar tab, the agenda card and a wall panel's
// family board: the calendars a person sees, one stream of time items over a
// range, the person's view kept on the hub, and the topic `calendar` that says
// which range changed; and the types of all of it. One event and every change
// are edit.ts, a child's four wishes wishes.ts.
import { request } from '../api/client';
import type { components } from '../api/schema';

type S = components['schemas'];
export type Calendar = S['Calendar'];
export type CalendarNew = S['CalendarNew'];
export type CalendarChange = S['CalendarChange'];
/** An item, with `face` where others of those it is for are switched off: whose face it shows on screen, null for nobody's (`useItems`). */
export type TimeItem = S['TimeItem'] & { face?: string | null };
export type Items = S['CalendarItems'];
export type Days = S['CalendarDays'];
export type View = S['CalendarView'];
export type CalSet = S['CalendarSet'];
export type Last = NonNullable<View['last']>;
export type ViewSettings = NonNullable<View['settings']>;
export type Event = S['CalendarEvent'];
export type EventChange = S['CalendarEventChange'];
export type HomeSettings = S['CalendarHomeSettings'];
export type Level = S['CalendarLevel'];
export type Detail = S['CalendarDetail'];
export type RepeatSkip = S['CalendarRepeatSkip'];
export type Scope = 'this' | 'following' | 'all';
export type Removed = S['CalendarRemoved'];
export type Wish = S['Wish'];
export type Wishes = S['Wishes'];

/** Limits of the API, as the contract writes them. */
/** The address's `?…` of what is given. */
export const query = (params: Record<string, string | undefined>) => {
  const s = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v) s.set(k, v);
  const out = s.toString();
  return out ? `?${out}` : '';
};

/** What the calendar's views read, and what the store keeps on the hub: loaded with the tab. Every other request is `edit.ts`'s. */
export const cal = {
  calendars: () => request<Calendar[]>('GET', '/calendars'),
  items: (from: string, to: string, calendars?: string[], people?: string[], layers?: string) =>
    request<Items>('GET', `/calendar/items${query({ from, to, calendars: calendars?.join(','), people: people?.join(','), layers })}`),
  days: (from: string, to: string, calendars?: string[], people?: string[]) => request<Days>('GET', `/calendar/days${query({ from, to, calendars: calendars?.join(','), people: people?.join(',') })}`),
  view: () => request<View>('GET', '/calendar/view'),
  /** Not a change of the record (the person's own, like their menu): it offers no Undo. */
  putView: (v: View) => request<View>('PUT', '/calendar/view', v, false, false, true),
};

/** Who got a wish, or would get it: how many, those the reader may know (`to`) and the rest (`others`). */
export interface WishTo {
  count: number;
  to?: string[];
  others?: number;
}

/** What the topic `calendar` sends: the calendars a person sees, a range that changed in some, or that the list changed. */
export interface CalendarTopic {
  calendars?: string[];
  from?: string;
  to?: string;
  list?: boolean;
  /** An event's reminder fell due: the item a page holds, shown at its level. */
  reminder?: { calendar: string; occurrence: string; at: string };
}

/** A holiday layer's id: `holidays:<area>`. */
export const isLayer = (id: string) => id.startsWith('holidays:');
/** Calendars synced with an account or read from a link. */
export const isSynced = (c: Pick<Calendar, 'source'>) => !!c.source && c.source !== 'homesm' && c.source !== 'holidays';
