// The home's Adaptive Lighting (docs/contracts/api.md, "Adaptive
// Lighting"), from the topic `adaptive_lighting` (the whole of it each time):
// which lights follow the sun's colour, what of each is paused, and turning
// it on and off for one light or a room. A light's controls, its room's page
// and Settings › Adaptive lighting read it.
import { signal } from '@preact/signals';
import { api } from '../api/client';
import type { AdaptiveLight, AdaptiveLighting, AdaptiveLightingSettings, Device, Part, PartRef } from '../api/types';
import { onTopic, places, useTopics } from './live';
import { has, partKind } from '../home/model';
import { t } from '../text/t';

export const adaptive = signal<AdaptiveLighting | null>(null);

onTopic('adaptive_lighting', (m) => {
  if (m.data && typeof m.data === 'object') adaptive.value = m.data as AdaptiveLighting;
});

/** Receives the home's Adaptive Lighting while the component is shown. */
export const useAdaptive = () => useTopics('adaptive_lighting');

/** Whether a part is a light that can follow: it has a colour, or a level to follow while brightness does. */
export function canFollow(device: Device, part: Part, brightness = true): boolean {
  return partKind(device, part) === 'light' && (has(part, 'color_temperature') || has(part, 'color') || (brightness && has(part, 'level')));
}

/** What a light's pause says: its colour, its brightness or both were set by hand. */
export function pausedText(paused: AdaptiveLight['paused'], long: boolean): string {
  const c = paused.includes('color');
  const l = paused.includes('level');
  const what = c && l ? 'both' : l ? 'level' : 'colour';
  return t(long ? `adaptive.paused_${what}_hint` : `adaptive.paused_${what}`);
}

/** The light as it follows now, if it does. */
export function followingOf(a: AdaptiveLighting | null, device: string, part: string): AdaptiveLight | undefined {
  return a?.following.find((l) => l.device === device && l.part === part);
}

const same = (r: PartRef, device: string, part: string) => r.device === device && r.part === part;

/** The settings, every field there, to change one thing and put them back. */
export function settingsOf(a: AdaptiveLighting): Required<AdaptiveLightingSettings> {
  return {
    places: a.places ?? [],
    lights: a.lights ?? [],
    except: a.except ?? [],
    warmest: a.warmest ?? 2200,
    coolest: a.coolest ?? 5000,
    brightness: a.brightness ?? false,
    lowest_level: a.lowest_level ?? 30,
  };
}

/** Turns following on or off for one light: chosen alone or taken out of its place's lights. */
export async function setLightFollows(a: AdaptiveLighting, device: Device, part: string, on: boolean) {
  const s = settingsOf(a);
  const id = device.id;
  const inPlace = !!device.place && (a.places ?? []).some((p) => placeHolds(p, device.place!));
  if (on) {
    s.except = s.except.filter((r) => !same(r, id, part));
    if (!inPlace && !s.lights.some((r) => same(r, id, part))) s.lights = [...s.lights, { device: id, part }];
  } else {
    s.lights = s.lights.filter((r) => !same(r, id, part));
    if (inPlace && !s.except.some((r) => same(r, id, part))) s.except = [...s.except, { device: id, part }];
  }
  adaptive.value = await api.setAdaptiveLighting(s);
}

/** Turns following on or off for a room's lights. */
export async function setPlaceFollows(a: AdaptiveLighting, place: string, on: boolean) {
  const s = settingsOf(a);
  s.places = on ? [...s.places.filter((p) => p !== place), place] : s.places.filter((p) => p !== place);
  adaptive.value = await api.setAdaptiveLighting(s);
}

/** Ends a light's pause. */
export async function resumeLight(device: string, part: string) {
  await api.resumeAdaptive(device, part);
}

/** Whether `outer` is `inner` or one of the places above it. */
export function placeHolds(outer: string, inner: string): boolean {
  const list = places.value ?? [];
  for (let p: string | undefined = inner, n = 0; p && n < 16; n++) {
    if (p === outer) return true;
    p = list.find((x) => x.id === p)?.parent ?? undefined;
  }
  return false;
}
