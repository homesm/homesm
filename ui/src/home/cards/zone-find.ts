// Finding a time zone by a city's name (the clock of places, an event's time
// zone, the calendar's second zone): its IANA name, and in the UI's
// language its city (Wien, Rom, Dunaj, Київ, Нью-Йорк) and big cities in
// it that are no zone of their own (München finds Europe/Berlin). Those
// names are one small table a language (cities/<lang>.json: CLDR's exemplar
// cities and HomeSM's own list, made by tools/cities/gen.mjs), loaded when a
// zone is first searched for. Letters are matched in any case and without
// accents: "mun" finds München.
import { lang, perLanguage } from '../../text/t';
import { allZones, cityOf, nameOf } from './zones';

type Table = Record<string, string>;
const TABLES = perLanguage(import.meta.glob<{ default: Table }>('./cities/*.json'));

/** The names of the language loaded last, by a zone's today's name: its city ('' when it is the zone's own), then big cities in it. */
let local: { lang: string; names: Map<string, string[]> } | null = null;

/** A text as it is searched for: in any case, without accents, spaces as IANA writes them. */
const fold = (s: string) => s.normalize('NFD').replace(/\p{M}/gu, '').toLocaleLowerCase().replace(/\s+/g, '_');

/** Loads the names of the UI's language once; true when they came now, so that a search finds more. */
export async function loadCityNames(): Promise<boolean> {
  const l = lang.value;
  if (local?.lang === l) return false;
  local = { lang: l, names: new Map() };
  const load = TABLES.get(l);
  if (!load) return false;
  try {
    const t = (await load()).default;
    local = { lang: l, names: new Map(Object.entries(t).map(([z, n]) => [nameOf(z), n.split('|')])) };
    return true;
  } catch {
    return false;
  }
}

const namesOf = (zone: string) => (local?.lang === lang.value ? local.names.get(nameOf(zone)) : undefined) ?? [];

/** A zone's city in the UI's language once its names are loaded (Wien), else as `cityOf` names it (Vienna). */
export const cityIn = (zone: string) => namesOf(zone)[0] || cityOf(zone);

/** The name a search found a zone by: its city, or a big city in it when only that holds the letters ("Mün": München). */
export function foundBy(zone: string, q: string): string {
  const s = fold(q.trim());
  const city = cityIn(zone);
  if ([city, cityOf(zone), zone].some((n) => fold(n).includes(s))) return city;
  return namesOf(zone).slice(1).find((n) => fold(n).includes(s)) ?? city;
}

/** Up to 8 time zones whose names hold these letters, those with a name that begins with them first. */
export function findZones(q: string, taken: Set<string>): string[] {
  const s = fold(q.trim());
  if (s.length < 2) return [];
  const hits = allZones().filter((z) => !taken.has(z) && [nameOf(z), z, ...namesOf(z)].some((n) => fold(n).includes(s)));
  const starts = (z: string) => [cityOf(z), ...namesOf(z)].some((n) => n && fold(n).startsWith(s));
  return hits.sort((a, b) => Number(starts(b)) - Number(starts(a))).slice(0, 8);
}
