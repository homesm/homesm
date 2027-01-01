// Zones for people and the map, as the people's pages use them
// (docs/contracts/api.md, "Zones and the map"): the home's zones, read once
// and read again after a change; where people and things are now, from the
// topic `map` while a map is shown; setting a person's own phone's place and
// being on the map; distances and the words for a zone. Nothing here is
// kept in the browser.
import { signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { request } from '../api/client';
import type { components } from '../api/schema';
import type { IconName } from '../kit/icons';
import { onTopic } from '../state/live';
import { system } from '../state/system';
import { quantity } from '../text/format';
import { t } from '../text/t';

export type Zones = components['schemas']['Zones'];
export type Zone = components['schemas']['Zone'];
export type ZoneNew = components['schemas']['ZoneNew'];
export type MapNow = components['schemas']['MapNow'];
export type MapPerson = MapNow['people'][number];
export type MapDevice = MapNow['devices'][number];

const enc = encodeURIComponent;
export const whereabouts = {
  zones: () => request<Zones>('GET', '/zones'),
  setZones: (b: { home_radius: number; zones: ZoneNew[] }) => request<Zones>('PUT', '/zones', b),
  map: () => request<MapNow>('GET', '/map'),
  sendLocation: (person: string, b: { latitude: number; longitude: number; accuracy: number }) =>
    request<void>('PUT', `/people/${enc(person)}/location`, b, false, false, true),
  forgetLocation: (person: string) => request<void>('DELETE', `/people/${enc(person)}/location`),
};

/** The home's zones, once read; `null` while not read or not for this person (a visitor). */
export const zones = signal<Zones | null>(null);
let reading: Promise<void> | null = null;
/** The zones were answered, also with a refusal. */
const answered = signal(false);

/** Reads the zones, once unless `again`. */
export function loadZones(again = false): Promise<void> {
  if (zones.peek() && !again) return Promise.resolve();
  if (reading && !again) return reading;
  reading = whereabouts.zones().then(
    (z) => {
      zones.value = z;
      answered.value = true;
    },
    () => {
      reading = null;
      answered.value = true;
    },
  );
  return reading;
}

/** Saves every zone and the home's radius, and shows what the hub kept. */
export async function saveZones(home_radius: number, list: ZoneNew[]): Promise<Zones> {
  const z = await whereabouts.setZones({ home_radius, zones: list });
  zones.value = z;
  return z;
}

/** Where people and things are now, from the topic `map`. */
export const mapNow = signal<MapNow | null>(null);
onTopic('map', (m) => {
  if (m.data && typeof m.data === 'object') mapNow.value = m.data as MapNow;
});

/** How long a map waits to know what it has to show, in ms: without the event connection no place comes. */
const WAIT_MS = 2000;

/** Whether it is known what stands on the map: the zones and the places came, or the wait is over. A map drawn then opens on all of it, and asks for no tile of another view. */
export function useMapKnown(): boolean {
  const [waited, setWaited] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setWaited(true), WAIT_MS);
    return () => clearTimeout(timer);
  }, []);
  return waited || (answered.value && !!mapNow.value);
}

/** A zone's name; the home's place is the home. */
export function zoneName(id: string | undefined): string | undefined {
  if (!id) return undefined;
  const z = zones.value;
  if (z?.home?.id === id) return system.value?.name || t('zones.home');
  return z?.zones.find((x) => x.id === id)?.name;
}

/** The icons a zone may have, its default first. */
export const ZONE_ICONS: IconName[] = ['pin', 'work', 'school', 'cart', 'users', 'star', 'home', 'globe', 'heart'];
export const zoneIcon = (z: Pick<Zone, 'icon'>): IconName => (ZONE_ICONS.find((i) => i === z.icon) ?? 'pin');

/** The sizes the simple sheet offers, in metres; More options takes any. */
export const SIZES = [100, 250, 1000, 5000];

/** Metres between two points on the earth. */
export function metres(a: { latitude: number; longitude: number }, b: { latitude: number; longitude: number }): number {
  const r = (d: number) => (d * Math.PI) / 180;
  const h = Math.sin(r(b.latitude - a.latitude) / 2) ** 2 + Math.cos(r(a.latitude)) * Math.cos(r(b.latitude)) * Math.sin(r(b.longitude - a.longitude) / 2) ** 2;
  return 2 * 6_371_008.8 * Math.asin(Math.min(1, Math.sqrt(h)));
}

/** A distance in the person's local format: "350 m", "2.3 km". */
export const distanceText = (m: number) => (m < 1000 ? quantity(Math.round(m / 10) * 10, 'metre', 0) : quantity(m, 'metre', 1));
