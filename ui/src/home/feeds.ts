// Live feeds the home screen needs beyond devices and places: the values of
// everything shown, and the last press of each button (buttons have events,
// not values, so their last press comes from the activity log).
import { signal } from '@preact/signals';
import { useEffect } from 'preact/hooks';
import { api } from '../api/client';
import type { Activity } from '../api/types';
import { onTopic, refused, useTopics } from '../state/live';
import { isAdmin } from '../state/system';
import { homePlace, rooms } from './model';

/** Subscribes to the values of the whole home: all of them for an administrator, else per place. */
export function useHomeValues() {
  const home = homePlace.value;
  const r = refused.value;
  const admin = isAdmin.value;
  let topics: string[] = [];
  if (admin && !r.has('values:all')) topics = ['values:all'];
  else if (home && !r.has(`values:${home.id}`)) topics = [`values:${home.id}`];
  else topics = rooms.value.map((p) => `values:${p.id}`).filter((x) => !r.has(x));
  useTopics(...topics);
}

/** The last event of each device, by device id. */
export const lastEvents = signal<ReadonlyMap<string, Activity>>(new Map());
const asked = new Set<string>();

function putEvent(a: Activity) {
  if (a.what !== 'event' || !a.device) return;
  const cur = lastEvents.peek().get(a.device);
  if (cur && cur.at >= a.at) return;
  const next = new Map(lastEvents.peek());
  next.set(a.device, a);
  lastEvents.value = next;
}

onTopic('activity', (m) => {
  const list = Array.isArray(m.data) ? (m.data as Activity[]) : m.data ? [m.data as Activity] : [];
  for (const a of list) putEvent(a);
});

/** Keeps the last press of these devices current while shown. */
export function useLastEvents(deviceIds: string[]) {
  const key = deviceIds.join(',');
  useTopics(deviceIds.length > 0 && 'activity');
  useEffect(() => {
    for (const id of deviceIds) {
      if (asked.has(id)) continue;
      asked.add(id);
      api.activity({ device: id, limit: 20 }).then(
        (page) => {
          const ev = page.entries.find((e) => e.what === 'event');
          if (ev) putEvent(ev);
        },
        () => asked.delete(id),
      );
    }
  }, [key]);
}
