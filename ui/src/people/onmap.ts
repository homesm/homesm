// What the map shows, for its page (MapPage.tsx) and for the card on a
// screen (home/cards/map.tsx): the home's zones as circles, the people and
// the things the asker may see as marks, and where each is in words.
import type { Colour } from '../api/types';
import type { IconName } from '../kit/icons';
import { deviceById, deviceIcon } from '../home/model';
import type { MapMark, MapZone } from '../map/PeopleMap';
import { household } from '../state/presence';
import { people, system } from '../state/system';
import { deviceName } from '../text/names';
import { t } from '../text/t';
import { distanceText, metres, zoneIcon, zoneName, zones, type MapNow } from './whereabouts';

/** A place older than this is shown faded, with its time. */
export const OLD_MS = 15 * 60_000;
export const isOld = (at: string) => Date.now() - Date.parse(at) > OLD_MS;

/** A person of the map, as far as the asker sees them. */
const personOf = (id: string): { name: string; colour?: Colour; role?: string } | undefined => household.value?.people.find((p) => p.id === id) ?? (people.value ?? []).find((p) => p.id === id);

export const homeName = () => system.value?.name || t('zones.home');

/** The home and its zones, each as its circle. */
export function circles(): MapZone[] {
  const z = zones.value;
  return [
    ...(z?.home ? [{ key: z.home.id, name: homeName(), latitude: z.home.latitude, longitude: z.home.longitude, radius: z.home_radius, icon: 'home' as IconName, home: true }] : []),
    ...(z?.zones ?? []).map((x) => ({ key: x.id, name: x.name, latitude: x.latitude, longitude: x.longitude, radius: x.radius, icon: zoneIcon(x) })),
  ];
}

/** The things and, over them, the people. */
export function marks(now: MapNow | null): MapMark[] {
  return [
    ...(now?.devices ?? []).map((d) => {
      const dev = deviceById.value.get(d.device);
      return { key: `${d.device}/${d.part}`, name: dev ? deviceName(dev) : d.device, latitude: d.latitude, longitude: d.longitude, accuracy: d.accuracy, icon: dev ? deviceIcon(dev) : ('pin' as IconName), old: isOld(d.at) };
    }),
    ...(now?.people ?? []).map((p) => {
      const who = personOf(p.id);
      return { key: p.id, name: who?.name ?? p.id, latitude: p.latitude, longitude: p.longitude, accuracy: p.accuracy, person: { id: p.id, colour: who?.colour, visitor: who?.role === 'visitor' }, old: isOld(p.at) };
    }),
  ];
}

/** Where a place is, in words: "At Work", "At home", "2.3 km from home". */
export function whereText(p: { latitude: number; longitude: number; zone?: string }): string | null {
  const home = zones.value?.home;
  if (p.zone && home?.id === p.zone) return t('onmap.at_home');
  const name = zoneName(p.zone);
  if (name) return t('presence.at_zone', { place: name });
  if (home) return t('onmap.from_home', { distance: distanceText(metres(home, p)) });
  return null;
}
