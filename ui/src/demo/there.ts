// A demo set in the visitor's city (docs/development/ui.md, "The visitor's city"). The story's home stands in
// London and the core says so to everyone; for a visitor from another city what is on the map is moved
// there (`into`), and in another country the calendar shows its public holidays in place of the British
// ones (`inTheCity`). The clock, the sun, the weather and the family's own days stay. Loaded only for them.
import { apiUrl, type Door } from '../api/client';
import type { components } from '../api/schema';
import { formatPrefs, textLocale } from '../text/format';
import { lang } from '../text/t';
import type { City } from './place';

type S = components['schemas'];
type Day = S['HolidayDay'];
type Calendar = S['Calendar'];
interface Point {
  latitude: number;
  longitude: number;
}

/** What belongs to the story's surroundings, its cabin too, is at most so many degrees from the home. */
const NEAR = 6;
/** The capabilities whose values say where something is (contracts/capabilities). */
const PLACES = new Set(['location', 'vehicle']);

const isItem = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v);
const round = (x: number) => Math.round(x * 1e5) / 1e5;

export interface There {
  /** An answer or a message of the core with its points moved to the city. */
  into<T>(came: T): T;
  /** Where a point was before it was moved: the home's own sun rises there. */
  from<P extends Point>(point: P): P;
}

/** The surroundings of the home at `home`, moved to `city`: every point stays as far from the home as it is, in the same direction. */
export function thereIn(city: Point, home: Point): There {
  const rad = Math.PI / 180;
  const wide = Math.cos(home.latitude * rad) / Math.max(Math.cos(city.latitude * rad), 0.05);
  const turn = (x: number) => ((((x + 180) % 360) + 360) % 360) - 180;
  const move: Record<string, (x: number) => number> = {
    latitude: (x) => (Math.abs(x - home.latitude) > NEAR ? x : round(Math.min(Math.max(city.latitude + x - home.latitude, -89), 89))),
    longitude: (x) => (Math.abs(x - home.longitude) > NEAR ? x : round(turn(city.longitude + (x - home.longitude) * wide))),
  };

  function walk(v: unknown): unknown {
    if (Array.isArray(v)) {
      let out = v;
      for (let i = 0; i < v.length; i++) {
        const y = walk(v[i]);
        if (y === v[i]) continue;
        if (out === v) out = [...v];
        out[i] = y;
      }
      return out;
    }
    if (!isItem(v)) return v;
    let out = v;
    const change = (k: string, y: unknown) => {
      if (y === v[k]) return;
      if (out === v) out = { ...v };
      out[k] = y;
    };
    // A device's value: one of the two on its own.
    if (typeof v.data === 'number' && PLACES.has(String(v.capability))) change('data', move[String(v.value)]?.(v.data) ?? v.data);
    for (const k in v) {
      const x = v[k];
      if (typeof x === 'number') change(k, move[k]?.(x) ?? x);
      else if (x && typeof x === 'object' && k !== 'demo_cities') change(k, walk(x));
    }
    return out;
  }

  return {
    into: <T>(came: T): T => walk(came) as T,
    from: (p) => ({ ...p, latitude: home.latitude + p.latitude - city.latitude, longitude: home.longitude + turn(p.longitude - city.longitude) / wide }),
  };
}

/** What the core says itself: neither the city's door nor any other stands before it. None where it does not answer. */
const read = <T,>(path: string): Promise<T | undefined> =>
  fetch(apiUrl(path), { credentials: 'same-origin' }).then(
    (r) => (r.ok ? (r.json() as Promise<T>) : undefined),
    () => undefined,
  );

/** A demo's door in the city: what is on the map is there, and so are the public holidays. */
export function inTheCity(there: There, city: Pick<City, 'country'>, door: Door): Door {
  const years = new Map<string, Promise<Day[] | undefined>>();
  /** An area's holidays in the years of two dates, by the core's own data. */
  const holidays = async (area: string, from: string, to: string, names = '') => {
    const days: Day[] = [];
    for (let y = Number(from.slice(0, 4)); y <= Number(to.slice(0, 4)); y++) {
      const path = `/holidays/${area.slice(0, 2)}?year=${y}${area.length > 2 ? `&region=${encodeURIComponent(area)}` : ''}${names && `&lang=${names}`}`;
      let year = years.get(path);
      if (!year) years.set(path, (year = read<S['Holidays']>(path).then((h) => h?.days)));
      const got = await year;
      if (!got) {
        years.delete(path);
        return undefined;
      }
      days.push(...got);
    }
    return days.filter((d) => d.date >= from && d.date <= to);
  };
  const theirs = (from: string, to: string) => holidays(city.country, from, to, lang.peek());
  const isLayer = (c: Calendar) => c.source === 'holidays' && c.area?.slice(0, 2) !== city.country;
  let layer: Promise<Calendar | undefined> | undefined;
  /** The home's layer of public holidays; none where it has none, or has the country's already. */
  const own = () => (layer ??= read<Calendar[]>('/calendars').then((all) => all?.find((c) => isLayer(c) && !c.school)));

  const name = () => new Intl.DisplayNames([textLocale()], { type: 'region' }).of(city.country) ?? city.country;
  const calendar = async (c: Calendar): Promise<Calendar> => {
    if (!isLayer(c)) return c;
    if (c.school) return { ...c, name: name() };
    const year = String(new Date().getFullYear());
    const days = await theirs(`${year}-01-01`, `${year}-12-31`);
    return days ? { ...c, name: name(), area: city.country, events: days.length } : c;
  };

  const items = async (came: S['CalendarItems'], asked: URLSearchParams): Promise<S['CalendarItems']> => {
    const c = await own();
    if (!c || asked.get('people') || (asked.has('layers') && !asked.get('layers')!.includes('holidays')) || (asked.get('calendars') && !asked.get('calendars')!.split(',').includes(c.id))) return came;
    const day = (at: string, less = 0) => new Date(Date.parse(at) - less).toLocaleDateString('sv', { timeZone: formatPrefs.peek().timeZone || 'UTC' });
    const days = await theirs(day(came.from), day(came.to, 1));
    if (!days) return came;
    const mine = days.map((d) => ({
      kind: 'holiday' as const, calendar: c.id, event: d.id, occurrence: `${d.id}~${d.date.replaceAll('-', '')}`, starts: d.date, ends: d.date, all_day: true, detail: 'full' as const, busy: false,
      title: d.name, can: [], holiday: { holiday_kind: d.kind, off: d.day_off, area: d.area, ...(d.part?.from && { from: d.part.from }) },
    }));
    const all = [...mine, ...came.items.filter((i) => i.calendar !== c.id)];
    return { ...came, items: all.sort((a, b) => (a.starts < b.starts ? -1 : a.starts > b.starts ? 1 : 0)) };
  };

  const days = async (came: S['CalendarDays']): Promise<S['CalendarDays']> => {
    const c = await own();
    const [out, there] = await Promise.all([c?.area && holidays(c.area, came.from, came.to), c && theirs(came.from, came.to)]);
    if (!out || !there) return came;
    const on = (list: Day[], date: string) => list.filter((d) => d.date === date);
    return {
      ...came,
      days: came.days.map((d) => {
        const [old, now] = [on(out, d.date), on(there, d.date)];
        if (!old.length && !now.length) return d;
        const { holidays: said, day_type: was, ...rest } = d;
        const left = (said ?? []).filter((n) => !old.some((o) => o.name === n));
        const names = [...new Set([...now.map((n) => n.name), ...left])];
        const off = now.find((n) => n.day_off);
        const weekend = [0, 6].includes(new Date(`${d.date}T12:00:00Z`).getUTCDay());
        // What someone has off themselves stands before a public holiday, and that before the rest.
        const type = was === 'vacation' || was === 'day_off' ? was : off ? (off.part ? 'half_day' : 'public_holiday') : was !== 'public_holiday' ? was : left.length ? 'school_holiday' : weekend ? 'weekend' : 'workday';
        return { ...rest, ...(names.length && { holidays: names }), ...(type && { day_type: type }) };
      }),
    };
  };

  /** The home's areas: the country, where HomeSM has its holidays. */
  const setting = async <V extends S['HolidaySettingView'] | null | undefined>(v: V): Promise<V> => {
    const year = String(new Date().getFullYear());
    return v?.areas.length && (await theirs(`${year}-01-01`, `${year}-12-31`)) ? { ...v, areas: [city.country] } : v;
  };

  return async (method, path, body, ask) => {
    const answer = await door(method, path, body, ask);
    // The system's form is answered from what the page shows (demo/door.ts): moved already.
    if (path === '/system' && method !== 'GET') return answer;
    const came = there.into(answer);
    if (method !== 'GET' || !came) return came;
    const [at, asked] = path.split('?') as [string, string?];
    switch (at) {
      case '/calendars':
        return Promise.all((came as Calendar[]).map(calendar));
      case '/calendar/items':
        return items(came as S['CalendarItems'], new URLSearchParams(asked));
      case '/calendar/days':
        return days(came as S['CalendarDays']);
      case '/holidays/settings': {
        const s = came as S['HolidaySettings'];
        return { ...s, home: await setting(s.home), me: await setting(s.me), country_from_zone: s.country_from_zone && city.country };
      }
      default:
        return at.startsWith('/calendars/holidays') ? calendar(came as Calendar) : came;
    }
  };
}
