// Each room's Room Lighting (docs/contracts/api.md, "Room Lighting"), from
// the topic `room_lighting` (the whole list each time): its settings, its
// state and its last run. The room's page, the Automations page and the
// room's lighting screen read it.
import { signal } from '@preact/signals';
import type { RoomLighting } from '../api/types';
import { onTopic, useTopics } from './live';

export const roomLighting = signal<RoomLighting[] | null>(null);

onTopic('room_lighting', (m) => {
  if (Array.isArray(m.data)) roomLighting.value = m.data as RoomLighting[];
});

/** Receives the home's Room Lighting while the component is shown. */
export const useRoomLighting = () => useTopics('room_lighting');

/** A room's, if it has one. */
export const roomLightingOf = (place: string) => (roomLighting.value ?? []).find((r) => r.place === place);

/** Puts one room's answer into the list, as the topic would. */
export function putRoom(r: RoomLighting) {
  const list = (roomLighting.value ?? []).filter((x) => x.place !== r.place);
  roomLighting.value = [...list, r];
}

/** Takes a removed room's out of the list. */
export function dropRoom(place: string) {
  roomLighting.value = (roomLighting.value ?? []).filter((x) => x.place !== place);
}
