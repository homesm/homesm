// The filter card (`filter`): the tiles of the devices of a kind, in a place
// and the places inside it, in a state (on, open, offline, a battery under a
// level, any), filled in the browser from the live values as devices come
// and go and their state changes; the hub keeps only the card. On the
// screen it is its tiles, each at the card's size, in name order, 60 at
// most, and nothing while none fits; while arranging it is one card that
// says what it shows and how many fit now. A chunk of its own, loaded with
// the first filter shown.
import type { Device } from '../../api/types';
import { unreachable } from '../../controls/values';
import { shown } from '../../state/commands';
import { devices, reading } from '../../state/live';
import { compare } from '../../text/format';
import { kindName } from '../../text/names';
import { t } from '../../text/t';
import type { CardOf, Placed, Where } from '../cards';
import { devicesByPlace, has, homePlace, partKind, placeName, tilesOf, trusted, within, type TileSpec } from '../model';
import { Frame, type CardProps } from './frame';

/** Tiles a filter card shows at most. */
export const MAX_TILES = 60;
/** A battery's level under which it shows, when the card names none. */
export const BATTERY_BELOW = 20;

type Filter = CardOf<'filter'>;

/** The place a filter looks in: its own, else the one it is in, else the whole home. */
export const filterPlace = (card: Filter, where?: Where) => card.place ?? where?.place ?? homePlace.value?.id;

const now = (d: Device, part: string, cap: string, value: string) => {
  const r = reading(d.id, part, cap, value).value;
  return trusted(r) ? r!.data : undefined;
};

/** Whether a device's battery is low, or under `below` %. */
function low(d: Device, below: number): boolean {
  for (const p of d.parts) {
    if (!has(p, 'battery')) continue;
    if (now(d, p.id, 'battery', 'low') === true) return true;
    const lvl = now(d, p.id, 'battery', 'level');
    if (typeof lvl === 'number' && lvl < below) return true;
  }
  return false;
}

/** Whether a tile's part is open: a door or a window, a blind, a valve. */
function open(s: TileSpec): boolean {
  const { device: d, part: p } = s;
  if (has(p, 'contact') && now(d, p.id, 'contact', 'open') === true) return true;
  const pos = has(p, 'window_covering') ? shown(d.id, p.id, 'window_covering', 'position').data : undefined;
  if (typeof pos === 'number' && pos > 0) return true;
  return has(p, 'valve') && now(d, p.id, 'valve', 'state') === 'open';
}

/** The tiles a filter card shows now, in name order, at most MAX_TILES. */
export function matches(card: Filter, where?: Where): TileSpec[] {
  const place = filterPlace(card, where);
  if (!place) return [];
  void devices.value;
  const byPlace = devicesByPlace.value;
  const list = [...within(place)].flatMap((id) => byPlace.get(id) ?? []);
  const kind = card.options?.kind;
  const state = card.options?.state ?? 'any';
  const below = card.options?.below ?? BATTERY_BELOW;
  const out: TileSpec[] = [];
  for (const d of list.sort((a, b) => compare(a.name, b.name))) {
    const tiles = tilesOf(d).filter((s) => !kind || partKind(d, s.part) === kind);
    if (!tiles.length) continue;
    // A device's own state: one tile for it, the first of its kind.
    if (state === 'offline' || state === 'battery') {
      if (state === 'offline' ? unreachable(d) : low(d, below)) out.push(tiles[0]!);
    } else
      for (const s of tiles) {
        if (state === 'on' && !(has(s.part, 'onoff') && shown(d.id, s.part.id, 'onoff', 'on').data === true)) continue;
        if (state === 'open' && !open(s)) continue;
        out.push(s);
      }
    if (out.length >= MAX_TILES) break;
  }
  return out.slice(0, MAX_TILES);
}

/** A filter card as the tiles it shows, each a device's card with the filter's size, condition, tap and hold. */
export function filled(p: Placed, where?: Where): Placed[] {
  const card = p.card as Filter;
  return matches(card, where).map((s) => ({
    key: `${p.key}~${s.key}`,
    spec: s,
    card: {
      type: 'device',
      device: s.device.id,
      part: s.part.id,
      ...(card.size ? { size: card.size } : {}),
      ...(card.when ? { when: card.when } : {}),
      ...(card.tap ? { tap: card.tap } : {}),
      ...(card.hold ? { hold: card.hold } : {}),
    },
    from: p.from,
  }));
}

/** What a filter shows, in words: "Lights that are on", "Lights that are on, Upstairs". */
export function filterWords(card: Filter, where?: Where): string {
  const kind = card.options?.kind;
  const state = card.options?.state ?? 'any';
  const what = kind ? kindName(kind, true) : t('filter.devices');
  const says =
    state === 'any'
      ? what
      : state === 'battery'
        ? t('filter.say_battery', { what, below: card.options?.below ?? BATTERY_BELOW })
        : t(`filter.say_${state}`, { what });
  // The place it is in goes without saying; another is named, but for the whole home.
  const place = card.place && card.place !== where?.place ? card.place : undefined;
  return !place || place === homePlace.value?.id ? says : t('filter.in_place', { what: says, place: placeName(place) });
}

/** A filter card while arranging, and in its sheet: what it shows, how many fit now, the first few. */
export function FilterCard({ card, where }: CardProps<'filter'>) {
  const list = matches(card, where);
  const names = [...new Set(list.map((s) => s.device.name))];
  return (
    <Frame icon="filter" name={card.name || filterWords(card, where)} state={t('filter.now', { count: list.length })} class="card-filter">
      {names.length > 0 && (
        <div class="card-body">
          <p class="small muted card-filter-names">{names.slice(0, 6).join(' · ')}</p>
        </div>
      )}
    </Frame>
  );
}
