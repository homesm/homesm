// The holiday areas of a home or a person as Settings › Calendar shows them:
// one row an area (a country or a region of it), with the school area it has
// beside it where a country's school holidays are of areas of their own (the
// Netherlands' three regions, a German school type). The hub keeps them as
// one list, a school area after the area it stands beside
// (docs/contracts/holidays.md, "How a home uses it").
import type { HolidayCountries } from '../api/types';

export type Countries = HolidayCountries['countries'];
export interface AreaRow {
  area: string;
  school?: string;
}
/** The most areas a home shows. */
export const MOST = 5;

const of = (list: Countries, area: string | undefined) => list.find((c) => c.id === area?.slice(0, 2));

/** Whether HomeSM has school holidays for an area's country. */
export const hasSchool = (list: Countries, area: string | undefined): boolean => !!of(list, area)?.school;

/** The areas of a country that only its school holidays know. */
const schoolOnly = (list: Countries, area: string | undefined) => {
  const c = of(list, area);
  return (c?.school?.regions ?? []).filter((r) => !c?.regions.some((x) => x.id === r.id));
};

/** The school areas to choose from beside an area: those below it, else those of the whole country. */
export function schoolAreas(list: Countries, area: string) {
  const all = schoolOnly(list, area);
  const below = all.filter((r) => r.id.startsWith(`${area}:`));
  return below.length ? below : all.filter((r) => !r.id.includes(':'));
}

/** The rows of a setting's areas. */
export function rowsOf(list: Countries, areas: string[]): AreaRow[] {
  const rows: AreaRow[] = [];
  for (const a of areas) {
    const beside = schoolOnly(list, a).some((r) => r.id === a) ? (rows.find((r) => !r.school && a.startsWith(`${r.area}:`)) ?? rows.find((r) => !r.school && r.area.slice(0, 2) === a.slice(0, 2))) : undefined;
    if (beside) beside.school = a;
    else rows.push({ area: a });
  }
  return rows;
}

/** The setting's areas of the rows, each once; without the school areas when school holidays are not shown. */
export const areasOf = (rows: AreaRow[], school: boolean): string[] => [...new Set(rows.flatMap((r) => (school && r.school ? [r.area, r.school] : [r.area])))];

/** A name as the search compares it: small letters, no accents. */
const fold = (s: string) => s.normalize('NFD').replace(/\p{M}/gu, '').toLocaleLowerCase();

/** Whether one of a country's names holds every word searched for. */
export const named = (q: string, ...names: string[]): boolean =>
  fold(q)
    .split(/\s+/)
    .every((w) => names.some((n) => fold(n).includes(w)));
