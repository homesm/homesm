// Cards on the home screen: what each room and page shows, in order. A
// place's list starts as generated, every device with its automatic card by
// name, and each layer changes it (layers.ts): cards changed by id, cards
// added, moved, hidden and shown again; a new lamp takes its place among the
// rest without anyone arranging it. A page shows the cards its layers add.
// Nothing here is stored; the layers are in screen.ts.
import type { Device, ScreenCard } from '../api/types';
import { deviceById, devicesByPlace, placeById, tilesOf, within, type TileSpec } from './model';
import { bare, deviceRef, mergeList, pageChanges, type Entry } from './layers';
import { arranging, favourites, layers, names, tileId } from './screen';
import { mayLook } from '../camera/parts';

export type Card = ScreenCard;
export type CardType = Card['type'];
export type CardSize = NonNullable<Card['size']>;
export type CardOf<T extends CardType> = Extract<Card, { type: T }>;

export const SIZES: CardSize[] = ['small', 'wide', 'large', 'full'];

const DEFAULT_SIZE: Record<CardType, CardSize> = {
  device: 'small',
  room: 'wide',
  group: 'small',
  graph: 'wide',
  gauge: 'small',
  forecast: 'wide',
  button: 'small',
  media: 'wide',
  thermostat: 'wide',
  list: 'wide',
  text: 'full',
  energy: 'wide',
  clock: 'small',
  activity: 'wide',
  filter: 'small',
  today: 'wide',
  chores: 'large',
  radar: 'large',
  map: 'large',
  // A conversation is large from the start and never small (docs/development/ui.md, "Chat").
  chat: 'large',
  agenda: 'wide',
  camera: 'wide',
  // A floor with its lamps to touch is never small nor wide (home/cards/plan.tsx).
  plan: 'large',
  // A web page and a picture need room; a card people make names its sizes (cards/marketplace.tsx).
  web: 'large',
  picture: 'full',
  marketplace: 'wide',
};

/** The entries an activity card shows at each size (cards/activity.tsx, and its sheet). */
export const ACTIVITY_FIT: Record<CardSize, number> = { small: 1, wide: 3, large: 7, full: 10 };

/** A card's size, its type's own when it names none. */
export const sizeOf = (c: Card): CardSize => c.size ?? DEFAULT_SIZE[c.type];
export const defaultSize = (type: CardType): CardSize => DEFAULT_SIZE[type];

/** Types that are a device's own card where it is. */
export const OWN = new Set<CardType>(['device', 'forecast', 'media', 'thermostat', 'list', 'camera']);

/** Where a card is: a place (a room, a floor, the home), a page of one's own, or among the favourites. */
export type Where =
  | { place: string; page?: undefined; favourites?: undefined }
  | { page: string; place?: undefined; favourites?: undefined }
  | { favourites: true; place?: undefined; page?: undefined };

export interface Placed {
  /** Its id: a device's card's (`d_x`, `d_x/part`) or a card's own. */
  key: string;
  card: Card;
  /** The device's tile it shows. */
  spec?: TileSpec;
  hidden?: boolean;
  /** A device's own card in its place (else a card a layer added). */
  tile?: boolean;
  /** The layer that added it (an index into `layers`); -1 for a device's card in its place. */
  from?: number;
}

/** Whether a device shows as several tiles, so its card must name the part. */
export const manyTiles = (s: TileSpec) => tilesOf(s.device).length > 1;
/** A device's card's id in its place. */
export const tileIdOf = (s: TileSpec) => tileId(s, manyTiles(s));
export const tileRefOf = (s: TileSpec): { device: string; part?: string } => (manyTiles(s) ? { device: s.device.id, part: s.part.id } : { device: s.device.id });

/** A device's automatic card: a forecast for a forecast, a thermostat for a thermostat, else its tile. */
export function autoCard(s: TileSpec): Card {
  const ref = tileRefOf(s);
  if (s.kind === 'weather' || s.kind === 'solar') return { type: 'forecast', ...ref };
  if (s.kind === 'thermostat') return { type: 'thermostat', ...ref };
  if (s.kind === 'choice') return { type: 'device', ...ref, size: 'wide' };
  return { type: 'device', ...ref };
}

/** The tile a card's id or a device and part name, if the device is still there. */
export function resolve(st: { device: string; part?: string }): TileSpec | undefined {
  const d = deviceById.value.get(st.device);
  if (!d) return undefined;
  const tiles = tilesOf(d);
  return tiles.find((x) => x.device.id === st.device && (!st.part || st.part === x.part.id)) ?? (st.part ? undefined : tiles[0]);
}

const ref = (c: Card) => (c.device ? { device: c.device, ...(c.part ? { part: c.part } : {}) } : undefined);

/** A card that names a device that is gone, or a floor plan's floor, or one the person may not see, or a camera they may not look through, shows only while editing, to be removed. */
const gone = (c: Card) => !arranging.value && ((!!c.device && !deviceById.value.has(c.device)) || (c.type === 'camera' && !!c.device && !mayLook(c.device)) || (c.type === 'plan' && !!c.place && !placeById.value.has(c.place)));

/** The devices a place's section shows: a room with the places inside it; a floor and the home their own. */
export function sectionDevices(place: string): Device[] {
  const byPlace = devicesByPlace.value;
  if (placeById.value.get(place)?.type === 'room') return [...within(place)].flatMap((id) => byPlace.get(id) ?? []);
  return byPlace.get(place) ?? [];
}

/** The generated list of a place: its devices' cards in order. */
export function generated(list: Device[]): { entries: Entry[]; specs: Map<string, TileSpec> } {
  const specs = new Map<string, TileSpec>();
  const entries = list.flatMap(tilesOf).map((s) => {
    const id = tileIdOf(s);
    specs.set(id, s);
    return { id, device: s.device.id, part: s.part.id, hidden: false, from: -1 };
  });
  return { entries, specs };
}

/** Entries as cards to show; hidden ones only while arranging. */
export function placed(list: Entry[], specs: Map<string, TileSpec>): Placed[] {
  const out: Placed[] = [];
  for (const e of list) {
    const tile = e.from < 0 ? specs.get(e.id) : undefined;
    if (tile) {
      out.push({ key: e.id, card: e.card ?? autoCard(tile), spec: tile, hidden: e.hidden, tile: true, from: -1 });
      continue;
    }
    const card = e.card as Card | undefined;
    if (!card) continue;
    const r = ref(card);
    const spec = r && OWN.has(card.type) ? resolve(r) : undefined;
    if ((card.type === 'device' && !spec) || gone(card)) continue;
    out.push({ key: e.id, card, spec, hidden: e.hidden, from: e.from });
  }
  return arranging.value ? out : out.filter((x) => !x.hidden);
}

/** The cards of a place with these devices, in order; hidden ones only while arranging. */
export function placeCards(place: string, list: Device[]): Placed[] {
  const { entries, specs } = generated(list);
  return placed(
    mergeList(
      entries,
      layers.value.map((l) => l.places?.[place]),
    ),
    specs,
  );
}

/** A page's cards, as its layers add and change them. */
export function pageCards(page: string): Placed[] {
  return placed(mergeList([], pageChanges(layers.value, page)), new Map());
}

/** The place whose section shows a device: the room it is in (or around its place), else its place. */
export function sectionOf(d: Device): string | undefined {
  let room: string | undefined;
  for (let p = d.place ? placeById.value.get(d.place) : undefined; p; p = p.parent ? placeById.value.get(p.parent) : undefined) {
    if (p.type === 'room') room = p.id;
    if (p.type === 'floor' || p.type === 'home') break;
  }
  return room ?? d.place;
}

/** The card a device has in its place, for showing it among the favourites the same way. */
export function ownCardOf(s: TileSpec): Card {
  const place = sectionOf(s.device);
  if (!place) return autoCard(s);
  // Hidden in its place or not: favourites show it as it is there.
  const list = mergeList(
    generated(sectionDevices(place)).entries,
    layers.value.map((l) => l.places?.[place]),
  );
  return (list.find((e) => e.from < 0 && e.id === tileIdOf(s))?.card as Card | undefined) ?? autoCard(s);
}

/** The favourites: each device shown as its own card in its place, and cards of their own. */
export function favouriteCards(): Placed[] {
  const out: Placed[] = [];
  for (const f of favourites.value) {
    if (typeof f === 'string') {
      const r = deviceRef(f);
      const spec = r ? resolve(r) : undefined;
      if (spec && names(f, spec) && !out.some((x) => x.key === `fav-${spec.key}`)) out.push({ key: `fav-${spec.key}`, card: ownCardOf(spec), spec, from: -1 });
      continue;
    }
    const card = bare(f) as Card;
    const r = ref(card);
    const spec = r && OWN.has(card.type) ? resolve(r) : undefined;
    if ((card.type === 'device' && !spec) || gone(card) || !f.id) continue;
    out.push({ key: f.id, card, spec, from: layers.value.length - 1 });
  }
  return out;
}

/** The cards where they are. */
export function cardsOf(where: Where): Placed[] {
  if (where.place) return placeCards(where.place, sectionDevices(where.place));
  if (where.page) return pageCards(where.page);
  return favouriteCards();
}
