// The part of the calendars' API (docs/contracts/api.md, "Calendars") the
// Calendar tab does not need to show itself: one event, every change (events,
// calendars, the home's settings), syncing, and bringing a file in. Loaded with
// what uses it: an event's sheet, the typed field, the settings. What the views
// read is api.ts, a child's wishes wishes.ts.
import { request } from '../api/client';
import type { Operation, SetupStep } from '../api/types';
import { type Calendar, type CalendarNew, type CalendarChange, type Event, type EventChange, type HomeSettings, type Removed, type Scope, query } from './api';

export const MAX_RANGE_DAYS = 92;
export const MAX_SETS = 20;
export const MAX_ALSO_IN = 5;
export const MAX_REMINDERS = 3;
export const MAX_TITLE = 100;
export const MAX_NOTES = 500;
export const MAX_PLACE = 200;

const enc = encodeURIComponent;

/** Whether an answer is an operation (a change written into a synced calendar's account: 202). */
export const isOperation = (x: unknown): x is Operation => !!x && typeof x === 'object' && 'state' in x && !('title' in x);

export const edit = {
  one: (id: string) => request<Calendar>('GET', `/calendars/${enc(id)}`),
  add: (b: CalendarNew) => request<Calendar>('POST', '/calendars', b),
  change: (id: string, b: CalendarChange) => request<Calendar>('PATCH', `/calendars/${enc(id)}`, b),
  homeSettings: () => request<HomeSettings>('GET', '/calendar/settings'),
  setHomeSettings: (b: HomeSettings) => request<HomeSettings>('PATCH', '/calendar/settings', b),
  sync: (id: string) => request<void>('POST', `/calendars/${enc(id)}/sync`),
  watch: (calendars: string[]) => request<void>('POST', '/calendar/watch', { calendars }, false, false, true),
  allowWrite: (id: string) => request<SetupStep>('POST', `/calendars/${enc(id)}/allow-write`),
  event: (id: string, ev: string) => request<Event>('GET', `/calendars/${enc(id)}/events/${enc(ev)}`),
  addEvent: (id: string, b: EventChange) => request<Event | Operation>('POST', `/calendars/${enc(id)}/events`, b),
  changeEvent: (id: string, ev: string, b: EventChange, occurrence?: string, scope?: Scope) =>
    request<Event | Operation>('PATCH', `/calendars/${enc(id)}/events/${enc(ev)}${query({ occurrence, scope: occurrence ? scope : undefined })}`, b),
  /** A calendar kept in HomeSM answers what undoes it, a synced one an operation. */
  removeEvent: (id: string, ev: string, occurrence?: string, scope?: Scope) =>
    request<Removed | Operation>('DELETE', `/calendars/${enc(id)}/events/${enc(ev)}${query({ occurrence, scope: occurrence ? scope : undefined })}`),
  /** Puts back what a removal took, within 30 s: the same event, with its UID. */
  undo: (id: string, undo: string) => request<Event>('POST', `/calendars/${enc(id)}/undo`, { undo }),
  restore: (id: string, ev: string) => request<Operation>('POST', `/calendars/${enc(id)}/events/${enc(ev)}/restore`),
  bringIn: (id: string, ics: string, replace: boolean) => request<{ added: number; left_out: number }>('POST', `/calendars/${enc(id)}/import`, { ics, replace }),
};
