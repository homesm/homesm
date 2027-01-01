// Changes while editing, each shown at once and kept for Undo (up to 50
// steps; typing into one field is one step). Every change goes into the
// person's own layer and keeps only what differs from the layers below: a
// card changed by its id, cards added with ids of their own, the fewest
// moves that give the order shown (each right after another, or first), and
// what is hidden or shown again; when a place, a page or a badge shows and
// a place's status line, each left out where it equals the layers below. A
// room nobody moved keeps arranging itself, and the person keeps getting
// the home's later changes. Saving is the edit bar's: on Done, when the
// page is left or hidden.
import { signal } from '@preact/signals';
import type { CardCondition, Place } from '../../api/types';
import type { Look } from '../../state/look';
import { toast } from '../../state/toasts';
import { t } from '../../text/t';
import { floorGroups, type TileSpec } from '../model';
import { autoCard, cardsOf, generated, manyTiles, resolve, sectionDevices, tileRefOf, type Card, type Placed, type Where } from '../cards';
import { applyCards, bare, deviceRef, emptyLayer, last, mergeList, mergeOrder, mergePages, pageChanges, placeLast, withLook, type CardChanges, type Entry, type Layer, type LayerCard, type Move, type Order } from '../layers';
import { STATUS_ITEMS, type StatusKey } from '../Status';
import { below, changeMine, favourites, layers, mine, names, toggleFavourite, type ScreenKind } from '../screen';

/** Steps Undo goes back. */
const HISTORY = 50;
/** Changes to one field closer together than this are one step. */
const SAME_STEP_MS = 5000;
/** Cards a page and a place hold at most, and favourites (the contract's limits). */
const MAX_PAGE = 100;
const MAX_PLACE = 500;
const MAX_FAVOURITES = 50;
const MAX_PAGES = 20;

type Background = NonNullable<Layer['background']>;

const past: Layer[] = [];
let lastStep: { key: string; at: number } | null = null;
export const canUndo = signal(false);

/** Keeps the person's layer as it is before a change, for Undo. */
function remember(step?: string) {
  const now = Date.now();
  if (step && lastStep?.key === step && now - lastStep.at < SAME_STEP_MS) {
    lastStep.at = now;
    return;
  }
  past.push(structuredClone(mine.peek()));
  if (past.length > HISTORY) past.shift();
  lastStep = step ? { key: step, at: now } : null;
  canUndo.value = true;
}

/** Puts the layer back as it was before the last change. */
export function undoEdit() {
  const before = past.pop();
  if (!before) return;
  changeMine(() => before);
  canUndo.value = past.length > 0;
  lastStep = null;
}

/** Forgets the steps, when editing ends. */
export function forget() {
  past.length = 0;
  lastStep = null;
  canUndo.value = false;
}

// ---- the person's layer ----

const letters = 'abcdefghijkmnpqrstuvwxyz23456789';
/** A card's own id, unique in practice: `c_` and ten letters and digits. */
export function newId(): string {
  const b = crypto.getRandomValues(new Uint8Array(10));
  return `c_${[...b].map((x) => letters[x & 31]).join('')}`;
}

/** A value written the same way whatever the order of its keys, to compare cards. */
function canon(v: unknown): string {
  if (Array.isArray(v)) return `[${v.map(canon).join(',')}]`;
  if (v && typeof v === 'object')
    return `{${Object.keys(v)
      .sort()
      .filter((k) => (v as Record<string, unknown>)[k] !== undefined)
      .map((k) => `${JSON.stringify(k)}:${canon((v as Record<string, unknown>)[k])}`)
      .join(',')}}`;
  return JSON.stringify(v);
}
export const sameCard = (a: unknown, b: unknown) => canon(a) === canon(b);

/**
 * The fewest moves that make `target` of `base`: the longest run already in
 * order stays put, every other one goes right after the one before it in
 * `target`, or first. What `base` has and `target` does not stays where it
 * is; what `target` has and `base` does not is passed over.
 */
export function fewestMoves(base: string[], target: string[]): Move[] {
  const pos = new Map(base.map((x, i) => [x, i]));
  const seq = [...new Set(target)].filter((x) => pos.has(x));
  const tails: number[] = [];
  const prev: (number | undefined)[] = [];
  seq.forEach((x, i) => {
    const p = pos.get(x)!;
    let lo = 0;
    let hi = tails.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (pos.get(seq[tails[mid]!]!)! < p) lo = mid + 1;
      else hi = mid;
    }
    prev[i] = lo > 0 ? tails[lo - 1] : undefined;
    tails[lo] = i;
  });
  const keep = new Set<number>();
  for (let i = tails[tails.length - 1]; i !== undefined; i = prev[i]) keep.add(i);
  return seq.flatMap((x, i) => (keep.has(i) ? [] : [i === 0 ? { id: x } : { id: x, after: seq[i - 1]! }]));
}

/** Leaves out what changes nothing: empty lists, places and pages without changes. */
function prune(l: Layer) {
  // A status line that says nothing, and conditions for no badge over the layers' below, are changes.
  const keep = new Set(['status', 'badges_when']);
  const tidy = (o: Record<string, unknown>) => {
    for (const k of Object.keys(o)) {
      const v = o[k];
      if (keep.has(k)) continue;
      if ((Array.isArray(v) && !v.length) || (v && typeof v === 'object' && !Array.isArray(v) && !Object.keys(v).length)) delete o[k];
    }
  };
  for (const [k, ch] of Object.entries(l.places ?? {})) {
    tidy(ch as Record<string, unknown>);
    if (!Object.keys(ch).length) delete l.places![k];
  }
  // A change to a page of a layer below that changes nothing goes; a page of one's own stays.
  const theirs = new Set(mergePages(below.peek()).map((p) => p.id));
  for (const p of l.pages ?? []) tidy(p as Record<string, unknown>);
  if (l.pages) l.pages = l.pages.filter((p) => !theirs.has(p.id) || Object.keys(p).length > 1);
  for (const o of [l.rooms, l.page_order]) if (o) tidy(o as Record<string, unknown>);
  tidy(l as unknown as Record<string, unknown>);
}

/** The person's changes for a place or a page, made where there are none. */
function changesOf(l: Layer, where: Where): CardChanges {
  if (where.place) return ((l.places ??= {})[where.place] ??= {});
  const pages = (l.pages ??= []);
  let p = pages.find((x) => x.id === where.page);
  if (!p) pages.push((p = { id: where.page! }));
  return p;
}

function editCards(where: Where, f: (ch: CardChanges) => void) {
  changeMine((l) => {
    f(changesOf(l, where));
    prune(l);
    return l;
  });
}

const mineAt = () => layers.peek().length - 1;

/** A place's or a page's list as the layers below make it. */
function belowList(where: Where): { entries: Entry[]; specs: Map<string, TileSpec> } {
  if (where.page) return { entries: mergeList([], pageChanges(below.peek(), where.page)), specs: new Map() };
  const g = generated(sectionDevices(where.place!));
  return {
    entries: mergeList(
      g.entries,
      below.peek().map((l) => l.places?.[where.place!]),
    ),
    specs: g.specs,
  };
}

/** The list the person's moves start from: the layers below, then what the person changed and added. */
function baseIds(where: Where): string[] {
  const list = belowList(where).entries;
  const l = mine.peek();
  applyCards(list, where.place ? l.places?.[where.place] : l.pages?.find((p) => p.id === where.page), mineAt(), false);
  return list.map((e) => e.id);
}

/** Writes the order shown, as the fewest moves over the layers below. */
function setOrder(where: Where, ids: string[]) {
  const moves = fewestMoves(baseIds(where), ids);
  editCards(where, (ch) => {
    if (moves.length) ch.move = moves;
    else delete ch.move;
  });
}

/** Whether the person's own layer added this card. */
const ownCard = (p: Placed | undefined) => !!p && p.from === mineAt() && !p.tile;

// ---- favourites ----

type Favourite = NonNullable<Layer['favourites']>[number];
const favKey = (f: Favourite) => {
  if (typeof f !== 'string') return f.id ?? '';
  const r = deviceRef(f);
  const spec = r && resolve(r);
  return spec && names(f, spec) ? `fav-${spec.key}` : f;
};

function setFavourites(list: Favourite[]) {
  changeMine((l) => {
    if (sameCard(list, last(below.peek(), 'favourites') ?? [])) delete l.favourites;
    else l.favourites = list;
    return l;
  });
}

// ---- cards ----

const find = (where: Where, key: string) => cardsOf(where).find((p) => p.key === key);

/** Changes a card; answers its key afterwards (it keeps its id). */
export function setCard(where: Where, key: string, card: Card, step?: string): string | undefined {
  remember(step && `${step}:${key}`);
  if (where.favourites) {
    // A device's card shown as it is in its place becomes a card of its own,
    // with its own size and options, once it is changed here.
    const list = [...favourites.peek()];
    const i = list.findIndex((f) => favKey(f) === key);
    if (i < 0) return undefined;
    const id = typeof list[i] === 'string' ? newId() : key;
    list[i] = { id, ...bare(card as LayerCard) } as Favourite;
    setFavourites(list);
    return id;
  }
  const p = find(where, key);
  editCards(where, (ch) => {
    const i = (ch.add ?? []).findIndex((c) => c.id === key);
    if (i >= 0) {
      ch.add![i] = { id: key, ...bare(card as LayerCard) } as LayerCard;
      return;
    }
    const b = belowList(where);
    const e = b.entries.find((x) => x.id === key);
    const spec = b.specs.get(key);
    const was = e?.card ?? (spec ? autoCard(spec) : undefined);
    if (was && sameCard(bare(card as LayerCard), bare(was as LayerCard))) delete ch.change?.[key];
    else (ch.change ??= {})[key] = bare(card as LayerCard);
  });
  return p ? key : undefined;
}

/** Puts a card at a place in the list (as shown while editing); answers its key. */
export function placeAt(where: Where, key: string, index: number, step = true): string {
  const keys = cardsOf(where).map((p) => p.key);
  const from = keys.indexOf(key);
  if (from < 0) return key;
  keys.splice(from, 1);
  keys.splice(Math.max(0, Math.min(index, keys.length)), 0, key);
  if (step) remember();
  if (where.favourites) {
    const list = [...favourites.peek()];
    list.sort((a, b) => keys.indexOf(favKey(a)) - keys.indexOf(favKey(b)));
    setFavourites(list);
  } else setOrder(where, keys);
  return key;
}

/** Moves a card one earlier or later; answers its key afterwards. */
export function moveCard(where: Where, key: string, dir: -1 | 1): string | undefined {
  const i = cardsOf(where).findIndex((p) => p.key === key);
  if (i < 0) return key;
  return placeAt(where, key, i + dir);
}

/** Moves a card to where another one is (dropped on it). */
export function moveTo(where: Where, key: string, to: string) {
  const j = cardsOf(where).findIndex((p) => p.key === to);
  if (key !== to && j >= 0) placeAt(where, key, j);
}

/** Hides a card in a place or on a page, or shows it again, against the layers below. */
function setHidden(where: Where, key: string, hidden: boolean) {
  const b = belowList(where).entries.find((x) => x.id === key);
  const was = b?.hidden ?? false;
  editCards(where, (ch) => {
    ch.hide = (ch.hide ?? []).filter((x) => x !== key);
    ch.show = (ch.show ?? []).filter((x) => x !== key);
    if (hidden !== was) (hidden ? ch.hide : ch.show).push(key);
  });
}

/** Takes a card out: one the person added goes; one of the layers below, or a device's, is hidden for them. */
function takeOut(where: Where, key: string) {
  const p = find(where, key);
  if (!p) return;
  if (where.favourites) {
    setFavourites(favourites.peek().filter((f) => favKey(f) !== key));
    return;
  }
  if (ownCard(p)) {
    const keys = cardsOf(where)
      .map((x) => x.key)
      .filter((k) => k !== key);
    editCards(where, (ch) => {
      ch.add = (ch.add ?? []).filter((c) => c.id !== key);
      if (ch.change) delete ch.change[key];
    });
    setOrder(where, keys);
  } else setHidden(where, key, true);
}

/** Removes a card (or hides it, when it is not the person's own), or takes a device off the favourites. */
export function removeCard(where: Where, key: string) {
  if (!find(where, key)) return;
  remember();
  takeOut(where, key);
}

/** Whether removing a card only hides it: a device's own, or one of the layers below. */
export const onlyHides = (where: Where, p: Placed) => !where.favourites && !ownCard(p);

/** Hides a device's card in its place, or shows it again. */
export function toggleHidden(place: string, spec: TileSpec) {
  const where = { place };
  const p = cardsOf(where).find((x) => x.tile && x.spec?.key === spec.key);
  if (!p) return;
  remember();
  setHidden(where, p.key, !p.hidden);
}

/** Shows a card of a layer below again. */
export function showCard(where: Where, key: string) {
  remember();
  setHidden(where, key, false);
}

export function toggleStar(spec: TileSpec) {
  remember();
  toggleFavourite(spec, manyTiles(spec));
}

function full(where: Where): boolean {
  const max = where.favourites ? MAX_FAVOURITES : where.page ? MAX_PAGE : MAX_PLACE;
  if (cardsOf(where).length < max) return false;
  toast({ tone: 'warn', text: t('edit.full', { count: max }) });
  return true;
}

/** Adds a card, at the end or right after `after` (first for null); answers its key. */
function put(where: Where, card: Card, after?: string | null): string {
  const id = newId();
  const c = { id, ...bare(card as LayerCard) } as LayerCard;
  if (where.favourites) {
    const list = [...favourites.peek()];
    const at = after === undefined ? list.length : after === null ? 0 : list.findIndex((f) => favKey(f) === after) + 1;
    list.splice(at, 0, c as Favourite);
    setFavourites(list);
    return id;
  }
  const keys = cardsOf(where).map((p) => p.key);
  editCards(where, (ch) => (ch.add ??= []).push(c));
  if (after !== undefined) {
    keys.splice(after === null ? 0 : keys.indexOf(after) + 1, 0, id);
    setOrder(where, keys);
  }
  return id;
}

/** Adds a card at the end; answers its key. */
export function addCard(where: Where, card: Card, _spec?: TileSpec): string | undefined {
  if (full(where)) return undefined;
  remember();
  return put(where, card);
}

/** Whether a card can be duplicated: any but a device's tile, which shows once in a list. */
export const canDuplicate = (p: Placed) => p.card.type !== 'device';

/** A second card like this one, right after it; answers its key. */
export function duplicateCard(where: Where, key: string): string | undefined {
  const p = find(where, key);
  if (!p || !canDuplicate(p) || full(where)) return undefined;
  remember();
  const { name: _, ...rest } = p.card;
  void _;
  return put(where, { ...rest, ...(p.card.name ? { name: p.card.name } : {}) } as Card, key);
}

/** A device's own card, in its place or among the favourites: it stays in its device's place. */
export const isDeviceCard = (where: Where, p: Placed) => !!p.tile || (!!where.favourites && p.key.startsWith('fav-'));

/** Where a card may be moved to: favourites, pages, and other places for a card that is not a device's own. */
export function destinations(where: Where, p: Placed): Where[] {
  const out: Where[] = [];
  if (!where.favourites) out.push({ favourites: true });
  for (const pg of mergePages(layers.peek()).filter((x) => !x.hidden)) if (pg.id !== where.page) out.push({ page: pg.id });
  if (!isDeviceCard(where, p)) {
    const rooms = floorGroups.peek().flatMap((g) => [...(g.floor ? [g.floor] : []), ...g.rooms]);
    for (const r of rooms) if (r.id !== where.place) out.push({ place: r.id });
  }
  return out;
}

/**
 * Moves a card to another place, a page or the favourites, at the end or
 * after `after` (first for null): it leaves where it was (a device's card
 * and one of a layer below are hidden there). Answers its key there.
 */
export function moveToOther(from: Where, key: string, to: Where, after?: string | null): string | undefined {
  const p = find(from, key);
  if (!p || full(to)) return undefined;
  remember();
  let landed: string;
  if (to.favourites && p.spec && (p.tile || p.card.type === 'device')) {
    const id = tileRefOf(p.spec).part ? `${p.spec.device.id}/${p.spec.part.id}` : p.spec.device.id;
    const list = favourites.peek().filter((f) => favKey(f) !== `fav-${p.spec!.key}`);
    const at = after === undefined ? list.length : after === null ? 0 : list.findIndex((f) => favKey(f) === after) + 1;
    list.splice(at, 0, id);
    setFavourites(list);
    landed = `fav-${p.spec.key}`;
  } else landed = put(to, p.card, after);
  takeOut(from, key);
  return landed;
}

/** Whether the person changed anything in a place or on a page. */
export function changedHere(where: Where): boolean {
  const l = mine.value;
  if (where.place) return !!l.places?.[where.place];
  if (where.page) {
    const p = l.pages?.find((x) => x.id === where.page);
    return !!p && mergePages(below.value).some((x) => x.id === where.page);
  }
  return l.favourites !== undefined;
}

/** Whether a layer below changes a place: then going back gives the home's, else the automatic. */
export const belowChanges = (where: Where) => (where.place ? below.value.some((l) => l.places?.[where.place!]) : true);

/** Drops the person's changes in a place, on a page of a layer below, or of the favourites. */
export function backToAutomatic(where: Where) {
  remember();
  changeMine((l) => {
    if (where.place) delete l.places?.[where.place];
    else if (where.page) l.pages = (l.pages ?? []).filter((p) => p.id !== where.page);
    else delete l.favourites;
    prune(l);
    return l;
  });
}

/** Puts a device's card on a page, or takes it off. */
export function togglePageCard(page: string, spec: TileSpec) {
  const where = { page };
  const on = cardsOf(where).find((p) => !p.hidden && p.card.type === 'device' && p.spec?.key === spec.key);
  if (on) {
    removeCard(where, on.key);
    return;
  }
  if (full(where)) return;
  remember();
  put(where, { type: 'device', ...tileRefOf(spec) } as Card);
}

export const onPage = (page: string, spec: TileSpec) => cardsOf({ page }).some((p) => !p.hidden && p.card.type === 'device' && p.spec?.key === spec.key);

// ---- rooms, floors, the top ----

/**
 * Writes a list of rooms (or the floors) in the order shown: `generated` is
 * its order without layers, `shown` the one wanted.
 */
function setRooms(generatedIds: string[], shown: string[]) {
  const moves = fewestMoves(
    mergeOrder(generatedIds, below.peek()).map((e) => e.id),
    shown,
  );
  changeMine((l) => {
    const o: Order = (l.rooms ??= {});
    o.move = [...(o.move ?? []).filter((m) => !generatedIds.includes(m.id)), ...moves];
    prune(l);
    return l;
  });
}

/** Moves a room up or down among its floor's (`shown`), or a floor among the floors. */
export function roomMove(generatedIds: string[], shown: Place[], i: number, dir: -1 | 1) {
  const j = i + dir;
  if (j < 0 || j >= shown.length) return;
  const ids = shown.map((p) => p.id);
  [ids[i], ids[j]] = [ids[j]!, ids[i]!];
  remember();
  setRooms(generatedIds, ids);
}

/** Hides a room, or shows it again, against the layers below. */
export function roomHide(generatedIds: string[], id: string) {
  const was = mergeOrder(generatedIds, below.peek()).find((e) => e.id === id)?.hidden ?? false;
  const now = mergeOrder(generatedIds, layers.peek()).find((e) => e.id === id)?.hidden ?? false;
  remember();
  changeMine((l) => {
    const o: Order = (l.rooms ??= {});
    o.hide = (o.hide ?? []).filter((x) => x !== id);
    o.show = (o.show ?? []).filter((x) => x !== id);
    if (!now !== was) (!now ? o.hide : o.show).push(id);
    prune(l);
    return l;
  });
}

/** The status lines on or off. */
export function setStatusLines(on: boolean) {
  remember();
  changeMine((l) => {
    if (on === (last(below.peek(), 'status_lines') ?? true)) delete l.status_lines;
    else l.status_lines = on;
    return l;
  });
}

/**
 * "Often used now" or the rooms as cards, on or off. Left out when the
 * layers below say the same; kept when none says, as an answer, so that it
 * is not offered again.
 */
export function setChoice(k: 'often_used' | 'room_cards', on: boolean) {
  remember();
  changeMine((l) => {
    const b = last(below.peek(), k);
    if (b !== undefined && on === b) delete l[k];
    else l[k] = on;
    return l;
  });
}

/** The badges at the top, in their order. */
export function setBadges(list: NonNullable<Layer['badges']>, all: readonly string[]) {
  remember();
  changeMine((l) => {
    if (sameCard(list, last(below.peek(), 'badges') ?? all)) delete l.badges;
    else l.badges = list;
    return l;
  });
}

/** When the badges show, by badge; what equals the layers' below is left out. */
export function setBadgesWhen(map: NonNullable<Layer['badges_when']>) {
  remember();
  changeMine((l) => {
    if (sameCard(map, last(below.peek(), 'badges_when') ?? {})) delete l.badges_when;
    else l.badges_when = map;
    return l;
  });
}

/** When a place's section shows (none: always), against the layers below. */
export function setPlaceWhen(place: string, w: CardCondition | undefined) {
  remember(`place-when:${place}`);
  const was = placeLast(below.peek(), place, 'when') ?? null;
  changeMine((l) => {
    const ch = changesOf(l, { place });
    const want = w ?? null;
    if (sameCard(want, was)) delete ch.when;
    else ch.when = want;
    prune(l);
    return l;
  });
}

/** What a place's status line says (none: the automatic line), against the layers below. */
export function setPlaceStatus(place: string, items: StatusKey[] | undefined) {
  remember();
  const was = placeLast(below.peek(), place, 'status') ?? [...STATUS_ITEMS];
  changeMine((l) => {
    const ch = changesOf(l, { place });
    const want = items ?? [...STATUS_ITEMS];
    if (sameCard(want, was)) delete ch.status;
    else ch.status = want;
    prune(l);
    return l;
  });
}

/**
 * Makes a filter card fixed: its tiles now become ordinary device cards
 * right where it was, and it goes. A device's own card in this place is
 * shown again rather than added twice. One step of Undo.
 */
export function makeFixed(where: Where, key: string, specs: TileSpec[], size?: Card['size']) {
  const p = find(where, key);
  if (!p) return;
  remember();
  if (where.favourites) {
    const list = [...favourites.peek()];
    const at = list.findIndex((f) => favKey(f) === key);
    const ids = specs.map((s) => (manyTiles(s) ? `${s.device.id}/${s.part.id}` : s.device.id)).filter((id) => !list.includes(id));
    list.splice(at < 0 ? list.length : at, 1, ...ids.slice(0, Math.max(0, MAX_FAVOURITES - list.length + 1)));
    setFavourites(list);
    return;
  }
  const max = where.page ? MAX_PAGE : MAX_PLACE;
  let after = key;
  for (const s of specs) {
    const list = cardsOf(where);
    const own = list.find((x) => x.tile && x.spec?.key === s.key);
    if (own) {
      if (own.hidden) setHidden(where, own.key, false);
      continue;
    }
    if (list.length >= max) break;
    after = put(where, { type: 'device', ...tileRefOf(s), ...(size ? { size } : {}) } as Card, after);
  }
  takeOut(where, key);
}

// ---- pages ----

/** A name as an id: its letters a to z and digits, `_` between words, at most `most` of them; `page` for a name without any. */
export const idOf = (name: string, most: number) =>
  name
    .normalize('NFKD')
    .replace(/[\u0300-\u036f]/g, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '')
    .slice(0, most) || 'page';

/** Adds a page of one's own; a ready-made one, and one made by others, comes with its icon and cards. One step of Undo. */
export function pageAdd(name: string, ready?: { icon?: string; cards: Card[] }): string | undefined {
  const all = mergePages(layers.peek());
  if (all.length >= MAX_PAGES) {
    toast({ tone: 'warn', text: t('arrange.pages_full', { count: MAX_PAGES }) });
    return undefined;
  }
  const base = idOf(name, 24);
  const taken = new Set(all.map((p) => p.id));
  let id = base;
  for (let n = 2; taken.has(id); n++) id = `${base}_${n}`;
  remember();
  changeMine((l) => {
    const add = (ready?.cards ?? []).slice(0, MAX_PAGE).map((c) => ({ ...c, id: newId() }) as LayerCard);
    (l.pages ??= []).push({ id, name, ...(ready?.icon ? { icon: ready.icon } : {}), ...(add.length ? { add } : {}) });
    return l;
  });
  return id;
}

/** Whether a page is the person's own (else a layer below's, which they change or hide). */
export const ownPage = (id: string) => !mergePages(below.value).some((p) => p.id === id);

function pageField(id: string, k: 'name' | 'icon', v: string) {
  const was = mergePages(below.peek()).find((p) => p.id === id);
  changeMine((l) => {
    const p = changesOf(l, { page: id }) as NonNullable<Layer['pages']>[number];
    if (was && v === was[k]) delete p[k];
    else p[k] = v;
    prune(l);
    return l;
  });
}

export function pageRename(id: string, name: string) {
  remember(`page-name:${id}`);
  pageField(id, 'name', name);
}

export function pageIcon(id: string, icon: string) {
  remember();
  pageField(id, 'icon', icon);
}

/** When a page shows (none: always), against the layers below. */
export function setPageWhen(id: string, w: CardCondition | undefined) {
  remember(`page-when:${id}`);
  const was = mergePages(below.peek()).find((p) => p.id === id);
  changeMine((l) => {
    const p = changesOf(l, { page: id }) as NonNullable<Layer['pages']>[number];
    const want = w ?? (was?.when ? null : undefined);
    if (want === undefined || (was && sameCard(want, was.when ?? null))) delete p.when;
    else p.when = want;
    prune(l);
    return l;
  });
}

/**
 * The picture behind the home screen, or behind one page: null for none, and
 * undefined for what the layers below say (a page: else the home screen's).
 */
export function setBackground(page: string | undefined, b: Background | null | undefined) {
  remember(`background:${page ?? ''}`);
  const was = page ? mergePages(below.peek()).find((p) => p.id === page)?.background : last(below.peek(), 'background');
  // Nothing below to take away: none is the same as saying nothing, but on a page, where the home screen's would show.
  const says = b === undefined || (b === null && !page && !was) || (was !== undefined && sameCard(b, was)) ? undefined : b;
  changeMine((l) => {
    const at = page ? (changesOf(l, { page }) as NonNullable<Layer['pages']>[number]) : l;
    if (says === undefined) delete at.background;
    else at.background = says;
    prune(l);
    return l;
  });
}

/** Changes the look of the edited layer; a field left undefined is as the layers below say. */
export function setLook(patch: Partial<Look>) {
  remember('look');
  changeMine((l) => withLook(l, patch));
}

/** Removes a page of one's own; hides one of a layer below. */
export function pageRemove(id: string) {
  remember();
  changeMine((l) => {
    const o: Order = (l.page_order ??= {});
    if (ownPage(id)) {
      l.pages = (l.pages ?? []).filter((p) => p.id !== id);
      o.move = (o.move ?? []).filter((m) => m.id !== id && m.after !== id);
    } else {
      o.show = (o.show ?? []).filter((x) => x !== id);
      if (!mergePages(below.peek()).find((p) => p.id === id)?.hidden) (o.hide ??= []).push(id);
    }
    prune(l);
    return l;
  });
}

/** Shows a page of a layer below again. */
export function pageShow(id: string) {
  remember();
  changeMine((l) => {
    const o: Order = (l.page_order ??= {});
    o.hide = (o.hide ?? []).filter((x) => x !== id);
    if (mergePages(below.peek()).find((p) => p.id === id)?.hidden) (o.show ??= []).push(id);
    prune(l);
    return l;
  });
}

// ---- the person's screen and the home's ----

/** Puts `l` in place of the edited layer as this kind of screen shows it ("Copy from…"): one step of Undo. */
export function replaceMine(l: Layer) {
  remember();
  changeMine(() => structuredClone({ ...l, format: mine.peek().format }));
}

/** In how many places the person's own layer differs from the home's screen. */
export function differences(l: Layer = mine.value): number {
  const ids = (o?: Order) => new Set([...(o?.move ?? []).map((m) => m.id), ...(o?.hide ?? []), ...(o?.show ?? [])]);
  const cards = (c?: CardChanges) => {
    const s = ids(c);
    for (const a of c?.add ?? []) if (a.id) s.add(a.id);
    for (const k of Object.keys(c?.change ?? {})) s.add(k);
    return s.size;
  };
  // "Often used now" and the look are the person's own choice, not a
  // difference of the arrangement; the rooms in full, when nothing below shows them as cards,
  // is the same screen (a "no" to the offer).
  let n = (['favourites', 'status_lines', 'badges', 'badges_when', 'background'] as const).filter((k) => l[k] !== undefined).length;
  if (l.room_cards !== undefined && l.room_cards !== (last(below.value, 'room_cards') ?? false)) n++;
  n += ids(l.rooms).size + ids(l.page_order).size;
  for (const c of Object.values(l.places ?? {})) n += cards(c) + (c.when !== undefined ? 1 : 0) + (c.status !== undefined ? 1 : 0);
  const theirs = new Set(mergePages(below.value).map((p) => p.id));
  for (const p of l.pages ?? []) n += theirs.has(p.id) ? cards(p) + (p.name !== undefined || p.icon !== undefined ? 1 : 0) + (p.when !== undefined ? 1 : 0) + (p.background !== undefined ? 1 : 0) : 1;
  return n;
}

/** A Chat card: the signed-in person's own, never in the home's layer. */
const isChat = (c: { type?: string } | string | undefined) => typeof c === 'object' && c.type === 'chat';

/**
 * The person's Chat cards in a layer, as a layer of their own: what "Use for
 * everyone" leaves in the person's layer, the rest going to the home's. In
 * their places and pages, at the end; among the favourites, after the
 * favourites everyone gets.
 */
export function chatCardsOf(l: Layer, everyone: Layer): Layer {
  const out = emptyLayer();
  for (const [place, ch] of Object.entries(l.places ?? {})) {
    const add = (ch.add ?? []).filter(isChat);
    if (add.length) (out.places ??= {})[place] = { add };
  }
  const pages = (l.pages ?? []).map((p) => ({ id: p.id, add: (p.add ?? []).filter(isChat) })).filter((p) => p.add.length);
  if (pages.length) out.pages = pages;
  const favs = (l.favourites ?? []).filter(isChat);
  // Within the contract's 50: as many of everyone's as leave room for the person's Chat cards.
  if (favs.length) out.favourites = [...(everyone.favourites ?? []).slice(0, Math.max(0, MAX_FAVOURITES - favs.length)), ...favs];
  return out;
}

/**
 * The person's Chat cards in their whole layer, as a layer of their own: its
 * layout for every kind of screen, and each kind's own layout under that kind
 * (`screens.<kind>`). What "Use for everyone" keeps; `everyone(kind)` is the
 * home's layer as that layout shows it (no kind: the layout of every kind
 * without one of its own).
 */
export function chatCardsKept(l: Layer, everyone: (kind?: ScreenKind) => Layer): Layer {
  const { screens, format: _f, ...rest } = l;
  void _f;
  const out = chatCardsOf(rest as Layer, everyone());
  for (const [kind, view] of Object.entries(screens ?? {}) as [ScreenKind, Layer][]) {
    const { format: _v, ...own } = chatCardsOf(view, everyone(kind));
    void _v;
    if (Object.keys(own).length) out.screens = { ...out.screens, [kind]: own };
  }
  return out;
}

/** The home's layer and the person's as one layer over the generated screen, without Chat cards, with the home's own look: what "Use for everyone" saves. */
export function flatten(): Layer {
  const all = layers.peek();
  const out = emptyLayer();
  for (const k of ['favourites', 'status_lines', 'badges', 'badges_when', 'room_cards', 'background'] as const) {
    const v = last(all, k);
    if (v !== undefined) (out as Record<string, unknown>)[k] = k === 'favourites' ? (v as Favourite[]).filter((f) => !isChat(f)) : v;
  }
  if (all[0]?.look) out.look = all[0].look;
  if (out.background === null) delete out.background;
  const groups = floorGroups.peek();
  const lists = [groups.filter((g) => g.floor).map((g) => g.floor!.id), ...groups.map((g) => g.rooms.map((r) => r.id))];
  const order: Order = {};
  for (const ids of lists) {
    const merged = mergeOrder(ids, all);
    order.move = [...(order.move ?? []), ...fewestMoves(ids, merged.map((e) => e.id))];
    order.hide = [...(order.hide ?? []), ...merged.filter((e) => e.hidden).map((e) => e.id)];
  }
  out.rooms = order;
  const places = new Set(all.flatMap((l) => Object.keys(l.places ?? {})));
  out.places = {};
  for (const place of places) {
    const g = generated(sectionDevices(place));
    const merged = mergeList(
      g.entries,
      all.map((l) => l.places?.[place]),
    ).filter((e) => (e.from < 0 || !e.hidden) && !isChat(e.card));
    const ch: CardChanges = {
      add: merged.filter((e) => e.from >= 0).map((e) => ({ id: e.id, ...e.card! }) as LayerCard),
      change: Object.fromEntries(merged.filter((e) => e.from < 0 && e.card).map((e) => [e.id, e.card!])),
      hide: merged.filter((e) => e.from < 0 && e.hidden).map((e) => e.id),
    };
    ch.move = fewestMoves([...g.entries.map((e) => e.id), ...ch.add!.map((c) => c.id!)], merged.map((e) => e.id));
    // When it shows and its status line, as the layers leave them; always and the automatic line are none.
    const when = placeLast(all, place, 'when');
    if (when) ch.when = when;
    const status = placeLast(all, place, 'status');
    if (status && !sameCard(status, STATUS_ITEMS)) ch.status = status;
    out.places[place] = ch;
  }
  out.pages = mergePages(all)
    .filter((p) => !p.hidden)
    .map((p) => ({
      id: p.id,
      name: p.name,
      ...(p.icon ? { icon: p.icon } : {}),
      ...(p.when ? { when: p.when } : {}),
      ...(p.background !== undefined ? { background: p.background } : {}),
      add: mergeList([], pageChanges(all, p.id))
        .filter((e) => !e.hidden && !isChat(e.card))
        .map((e) => ({ id: e.id, ...e.card! }) as LayerCard),
    }));
  // What changes nothing is left out, as everywhere.
  for (const p of out.pages) if (!p.add?.length) delete p.add;
  const keep = { ...out };
  for (const [k, ch] of Object.entries(keep.places ?? {})) {
    for (const f of ['add', 'hide', 'move'] as const) if (!ch[f]?.length) delete ch[f];
    if (!Object.keys(ch.change ?? {}).length) delete ch.change;
    if (!Object.keys(ch).length) delete keep.places![k];
  }
  if (!Object.keys(keep.places ?? {}).length) delete keep.places;
  if (!order.move?.length) delete order.move;
  if (!order.hide?.length) delete order.hide;
  if (!Object.keys(order).length) delete keep.rooms;
  if (!keep.pages?.length) delete keep.pages;
  return keep;
}


