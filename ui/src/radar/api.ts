// The home's rain radar (docs/maps.md, "Rain radar"): its source, area and
// the pictures of the last two hours, kept in one signal for every view
// that shows it (the page, a card, a device's page). It is read when the
// first view opens and again when the next picture is expected (`next`);
// nothing is read while no view shows it, and nothing polls.
import { signal } from '@preact/signals';
import { useEffect } from 'preact/hooks';
import type { components } from '../api/schema';
import { here, request } from '../api/client';
import type { Device } from '../api/types';
import { system } from '../state/system';

export type Radar = components['schemas']['Radar'];
export type RadarFrame = NonNullable<Radar['frames']>[number];

/** The API of the home this tab shows: a picture's address is under it. */
const root = here ? `/api/v1/homes/${encodeURIComponent(here.id)}/api` : '/api/v1';

export const getRadar = () => request<Radar>('GET', '/maps/radar');
export const addRadarDevice = (name: string) => request<Device>('POST', '/maps/radar/device', { name });
/** A picture's address, for an image the browser loads itself. */
export const frameUrl = (f: RadarFrame) => `${root}${f.url}`;

/** The home's place where the person may see it (administrators): the radar's map marks it. */
export function homeAt(): { latitude: number; longitude: number } | null {
  const l = system.value?.location;
  return l?.latitude !== undefined && l.longitude !== undefined ? { latitude: l.latitude, longitude: l.longitude } : null;
}

/** The radar as last read; null before the first answer. */
export const radar = signal<Radar | null>(null);
/** Reading it failed (the hub, not the weather service, did not answer). */
export const radarFailed = signal(false);

let users = 0;
let timer: ReturnType<typeof setTimeout> | undefined;
let readAt = 0;
let reading: Promise<void> | null = null;
/** A source that was late is asked again after this, at the soonest. */
const SOONEST = 15_000;
const LATEST = 15 * 60_000;

function schedule() {
  clearTimeout(timer);
  const r = radar.value;
  if (!users || !r?.source) return;
  const next = r.next ? Date.parse(r.next) : NaN;
  const wait = Number.isFinite(next) ? next - Date.now() + 2000 : 60_000;
  timer = setTimeout(() => void read(), Math.min(Math.max(wait, SOONEST), LATEST));
}

/** Reads the radar now (once at a time). */
export function read(): Promise<void> {
  reading ??= getRadar()
    .then(
      (r) => {
        radar.value = r;
        radarFailed.value = false;
      },
      () => {
        radarFailed.value = true;
      },
    )
    .finally(() => {
      readAt = Date.now();
      reading = null;
      schedule();
    });
  return reading;
}

/** The radar for a view: read when the first view opens or what was read is old. */
export function useRadar(): Radar | null {
  useEffect(() => {
    users++;
    if (!radar.value || Date.now() - readAt > 60_000) void read();
    else schedule();
    return () => {
      users--;
      if (!users) clearTimeout(timer);
    };
  }, []);
  return radar.value;
}

/** Picture addresses loaded or loading, so that the player waits for the next one. */
const loaded = new Map<string, Promise<void>>();
const KEPT = 60;

/** Loads a picture into the browser's cache; resolves when it is in (or failed). */
export function preload(url: string): Promise<void> {
  let p = loaded.get(url);
  if (!p) {
    p = new Promise<void>((done) => {
      const img = new Image();
      img.onload = () => done();
      img.onerror = () => done();
      img.src = url;
    });
    loaded.set(url, p);
    if (loaded.size > KEPT) {
      const oldest = loaded.keys().next().value;
      if (oldest !== undefined) loaded.delete(oldest);
    }
  }
  return p;
}
