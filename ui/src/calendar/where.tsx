// An event's place (docs/contracts/api.md, "Places and time zones in
// events"), loaded with the event's sheet. The Where field suggests, in this
// order, the home's own place and its zones, the places this home used
// before (GET /calendar/places) and, only where the home has address search
// on, addresses (GET /maps/search: the typed words then go to Photon through
// the home, and the field says so). A chosen place keeps its text, its point
// and the zone it lies in; text typed without a suggestion keeps no point.
// In the sheet a place shows on a small map of the map's own tiles, loaded
// when the sheet opens, with "Open in maps": the phone's own maps app on a
// phone (maps: on an iPhone or iPad, geo: on others), HomeSM's own Map
// elsewhere, never an outside map site. A place that is not on the
// map (a synced event's address nobody knows) is looked up only when a person
// who may change the event, or who owns its synced calendar, presses "Find on
// the map", and the point they keep is the core's own.
import type { JSX } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api, request } from '../api/client';
import type { components } from '../api/schema';
import { Icon, type IconName } from '../kit/icons';
import { Button, Spinner, TextField, cx } from '../kit/kit';
import { LazyMap, sourceOf } from '../map/lazy';
import { system } from '../state/system';
import { errorText } from '../state/errors';
import { lang, t } from '../text/t';
import { type Calendar, type Event, type TimeItem, isSynced } from './api';
import { edit, MAX_PLACE } from './edit';
import { ownsIt } from './words';
import './where.css';

type Places = components['schemas']['CalendarPlaces'];
type Zone = components['schemas']['Zone'];
export type Point = components['schemas']['PlacePoint'];
/** A place as an event keeps it. */
export interface Place {
  text: string;
  point?: Point | null;
  zone?: string | null;
}
interface Found {
  title: string;
  latitude: number;
  longitude: number;
}

/** Addresses are asked for from this many letters, this long after the last key, as the map's own search does. */
const FROM_LETTERS = 3;
const PAUSE_MS = 330;
/** Places used before shown at once. */
const USED_SHOWN = 5;

let read: Promise<Places> | null = null;
/** The home's zones and the places it used before, read again when a Where field opens. */
function homePlaces(again = false): Promise<Places> {
  if (!read || again) read = request<Places>('GET', '/calendar/places').catch(() => ({ zones: [], used: [] }));
  return read;
}

/** The home's own circle first, named Home, then its zones. */
const circlesOf = (p: Places | null): Zone[] => (p ? [...(p.home ? [{ ...p.home, name: t('zones.home'), icon: 'home' }] : []), ...p.zones] : []);

/** The places used before, less those that are a zone already listed by its own name ("School" used before is the zone School). */
export const usedShown = (p: Places | null, circles: Zone[] = circlesOf(p)): Places['used'] =>
  (p?.used ?? []).filter((u) => !circles.some((z) => u.zone === z.id && u.text.trim().toLocaleLowerCase() === z.name.trim().toLocaleLowerCase()));
const iconOf = (z: Zone) => (z.icon ?? 'pin') as IconName;
const searchOn = () => system.value?.maps?.search === true;
const round = (v: number) => Math.round(v * 1e5) / 1e5;

/** "In School zone", beside a place. */
function InZone({ id, circles }: { id?: string | null; circles: Zone[] }) {
  const z = circles.find((x) => x.id === id);
  return z ? (
    <span class="cal-in-zone">
      <Icon name={iconOf(z)} size={14} />
      {t('cal.in_zone', { zone: z.name })}
    </span>
  ) : null;
}

/** The Where field of the event's form. */
export function WhereField({ place, onPlace }: { place: Place; onPlace: (p: Place) => void }) {
  const [open, setOpen] = useState(false);
  const [list, setList] = useState<Places | null>(null);
  const [found, setFound] = useState<Found[]>([]);
  const [looking, setLooking] = useState(false);
  // Only words typed here go to the address search: a place the field opened with (a synced
  // event's LOCATION, an import's) is looked up only when a person presses "Find on the map".
  const [typed, setTyped] = useState(false);
  useEffect(() => void homePlaces(true).then(setList), []);
  const q = place.text.trim();
  const search = searchOn();
  useEffect(() => {
    setFound([]);
    if (!open || !typed || !search || q.length < FROM_LETTERS || place.point) return;
    const id = setTimeout(() => {
      setLooking(true);
      api.mapSearch(q, lang.value).then(
        (r) => (setFound(r.slice(0, 5)), setLooking(false)),
        () => setLooking(false),
      );
    }, PAUSE_MS);
    return () => clearTimeout(id);
  }, [q, open, typed, search]);
  const circles = circlesOf(list);
  // A chosen place shows every suggestion again, with a tick on it.
  const k = place.point ? '' : q.toLocaleLowerCase();
  const has = (s: string) => s.toLocaleLowerCase().includes(k);
  const zones = circles.filter((z) => has(z.name));
  const used = usedShown(list, circles).filter((u) => has(u.text)).slice(0, USED_SHOWN);
  const pick = (p: Place) => {
    onPlace(p);
    setOpen(false);
  };
  const row = (key: string, icon: IconName, title: string, sub: string | undefined, p: Place, tag?: string) => (
    <li key={key}>
      <button type="button" class={cx('cal-where-row', p.text === place.text && 'is-on')} role="option" aria-selected={p.text === place.text} onClick={() => pick(p)}>
        <span class="cal-where-icon">
          <Icon name={icon} size={16} />
        </span>
        <span class="row-text">
          <span class="row-title">{title}</span>
          {sub && <span class="row-sub">{sub}</span>}
        </span>
        {tag && <span class="muted small">{tag}</span>}
        {p.text === place.text && <Icon name="check" size={16} />}
      </button>
    </li>
  );
  const group = (label: string, icon: IconName, rows: JSX.Element[]) =>
    rows.length > 0 && (
      <>
        <li class="cal-where-head" role="presentation">
          <Icon name={icon} size={14} />
          {label}
        </li>
        {rows}
      </>
    );
  return (
    <div
      class="cal-where"
      onFocusOut={(e) => {
        const to = (e as FocusEvent).relatedTarget as Node | null;
        if (!to || !(e.currentTarget as HTMLElement).contains(to)) setOpen(false);
      }}
    >
      <TextField
        label={t('cal.place')}
        value={place.text}
        maxLength={MAX_PLACE}
        autoComplete="off"
        role="combobox"
        aria-expanded={open}
        aria-controls="cal-where-list"
        onFocus={() => setOpen(true)}
        onKeyDown={(e: KeyboardEvent) => e.key === 'Escape' && open && (e.stopPropagation(), setOpen(false))}
        onValue={(v) => (onPlace({ text: v }), setTyped(true), setOpen(true))}
        hint={search ? t('cal.where_photon') : t('cal.where_no_search')}
      />
      {open && (zones.length > 0 || used.length > 0 || found.length > 0 || looking) && (
        <ul class="cal-where-list" id="cal-where-list" role="listbox" aria-label={t('cal.place')}>
          {group(
            t('cal.where_zones'),
            'map',
            zones.map((z) => row(z.id, iconOf(z), z.name, t('cal.within', { metres: z.radius }), { text: z.name, point: { latitude: z.latitude, longitude: z.longitude }, zone: z.id })),
          )}
          {group(
            t('cal.where_used'),
            'history',
            used.map((u) => row(`u${u.text}`, 'pin', u.text.split(',')[0]!, u.text.split(',').slice(1).join(',').trim() || undefined, { text: u.text, point: u.point ?? null, zone: u.zone ?? null })),
          )}
          {group(
            t('cal.where_addresses'),
            'search',
            found.map((f, i) => row(`f${i}`, 'globe', f.title.split(',')[0]!, f.title.split(',').slice(1).join(',').trim() || undefined, { text: f.title.slice(0, MAX_PLACE), point: { latitude: round(f.latitude), longitude: round(f.longitude) } }, t('cal.where_address'))),
          )}
          {looking && (
            <li class="cal-where-head" role="presentation">
              <Spinner />
            </li>
          )}
        </ul>
      )}
      <InZone id={place.zone} circles={circles} />
    </div>
  );
}

/** Whether this screen is a phone's: "Open in maps" is then the phone's own map app. */
const phone = () => window.matchMedia('(max-width: 599px)').matches;

/** The phone's own maps app at a point: Apple's `maps:` on an iPhone or iPad, whose Safari does nothing with `geo:`
 *  (an iPad that says it is a Mac has touch), else `geo:` (RFC 5870). Neither opens a map site. */
export function mapsLink(at: string, name: string, ua = navigator.userAgent, touch = navigator.maxTouchPoints): string {
  const apple = /iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && touch > 1);
  const q = encodeURIComponent(name);
  return apple ? `maps:?ll=${at}&q=${q}` : `geo:${at}?q=${at}(${q})`;
}

/** The event's place in its sheet: its text and zone, its small map and "Open in maps", or "Find on the map". */
export function PlaceView({ item, ev, c, onKept }: { item: TimeItem; ev: Event | null; c?: Calendar; onKept: () => void }) {
  const [list, setList] = useState<Places | null>(null);
  const [found, setFound] = useState<Found[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState('');
  const [, go] = useLocation();
  useEffect(() => void homePlaces().then(setList), []);
  const text = ev?.place ?? item.place;
  if (item.detail === 'busy' || !text) return null;
  const point = ev?.place_point ?? item.place_point;
  // Matched in the home by its name, not chosen by a person: they may still find it on the map.
  const matched = !!ev?.place_matched;
  const zone = ev?.place_zone ?? item.place_zone;
  const circles = circlesOf(list);
  const circle = circles.find((z) => z.id === zone);
  // Whoever may change the event, or whoever owns its synced calendar (a meeting, a link).
  const may = !!item.can?.includes('edit') || (!!c && isSynced(c) && ownsIt(c));
  const at = point && `${point.latitude},${point.longitude}`;
  const find = async () => {
    setBusy(true);
    setErr('');
    try {
      setFound((await api.mapSearch(text, lang.value)).slice(0, 5));
    } catch (e) {
      setErr(errorText(e));
    }
    setBusy(false);
  };
  const keep = async (f: Found) => {
    setBusy(true);
    try {
      await edit.changeEvent(item.calendar, item.event, { place_point: { latitude: round(f.latitude), longitude: round(f.longitude) } });
      setFound(null);
      onKept();
    } catch (e) {
      setErr(errorText(e));
    }
    setBusy(false);
  };
  return (
    <div class="stack-sm">
      <p class="cluster small">
        <Icon name="pin" size={14} />
        {text}
        <InZone id={zone} circles={circles} />
      </p>
      {point && (
        <>
          <div class="cal-map">
            <LazyMap pin={point} zoom={15} circle={circle ?? null} source={sourceOf(system.value?.maps?.source)} label={text} />
          </div>
          <p class="cluster small muted">
            {phone() ? (
              <a class="btn btn-secondary btn-sm" href={mapsLink(at ?? '', text ?? '')}>
                <Icon name="map" size={16} />
                {t('cal.open_maps')}
              </a>
            ) : (
              <Button size="sm" icon="map" onClick={() => go(`/people/map?at=${at}&name=${encodeURIComponent(text)}`)}>
                {t('cal.open_maps')}
              </Button>
            )}
            {phone() ? t('cal.open_maps_phone') : t('cal.open_maps_home')}
          </p>
        </>
      )}
      {(!point || matched) &&
        may && (
          <div class="cal-note cal-find" role="note">
            <span>{matched ? t('cal.place_matched') : t('cal.not_on_map')}</span>
            {searchOn() ? (
              found === null && (
                <Button size="sm" icon="search" busy={busy} onClick={() => void find()}>
                  {t('cal.find_on_map')}
                </Button>
              )
            ) : (
              <span class="small">{t('cal.where_no_search')}</span>
            )}
            {found?.length === 0 && <span class="small">{t('cal.found_none')}</span>}
            {!!found?.length && (
              <ul class="cal-where-list">
                {found.map((f, i) => (
                  <li key={i}>
                    <button type="button" class="cal-where-row" disabled={busy} onClick={() => void keep(f)}>
                      <span class="cal-where-icon">
                        <Icon name="globe" size={16} />
                      </span>
                      <span class="row-text">
                        <span class="row-title">{f.title}</span>
                      </span>
                      <span class="small">{t('cal.found_keep')}</span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
            {err && <span class="field-error">{err}</span>}
          </div>
        )}
    </div>
  );
}
