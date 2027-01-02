// The home screen's layers (format 2), merged here in the browser: each list
// (a place's cards, a page's cards, the floors, a floor's rooms, the pages)
// starts as generated and each layer in turn changes it: its changes replace
// cards by id, what it adds goes at the end, its moves are made one after
// another (right after another, or first; one whose anchor is not there is
// passed over), then what it shows again and hides. The rules are the
// contract's ("The home screen" in docs/contracts/api.md); the core keeps
// the layers and never merges them.
import type { Screen } from '../api/types';

export type Layer = Screen;
export type CardChanges = NonNullable<Layer['places']>[string];
export type Order = NonNullable<Layer['rooms']>;
export type Move = NonNullable<Order['move']>[number];
export type LayerPage = NonNullable<Layer['pages']>[number];
export type LayerCard = NonNullable<CardChanges['add']>[number];

export const FORMAT = 2;
export const emptyLayer = (): Layer => ({ format: FORMAT as Layer['format'] });

/** One entry of a list: its id, and the layer that added it (-1: generated). */
export interface Entry {
  id: string;
  /** A device's card in its place: the device and part. */
  device?: string;
  part?: string;
  card?: LayerCard;
  hidden: boolean;
  /** The layer that added it, -1 for the generated screen. */
  from: number;
}

/** A device's card's id (`d_x` or `d_x/part`), split; none for any other id. */
export function deviceRef(id: string): { device: string; part?: string } | undefined {
  if (!id.startsWith('d_')) return undefined;
  const i = id.indexOf('/');
  return i < 0 ? { device: id } : { device: id.slice(0, i), part: id.slice(i + 1) };
}

/** Where an id is in a list: its own, or a device's (its first card, or its part's). */
export function findIn(list: Entry[], id: string): number {
  const i = list.findIndex((x) => x.id === id);
  if (i >= 0) return i;
  const r = deviceRef(id);
  if (!r) return -1;
  return list.findIndex((x) => x.device === r.device && (!r.part || r.part === x.part));
}

/** A layer's moves, shown again and hidden, on a list. */
export function applyOrder(list: Entry[], o: Order | undefined) {
  if (!o) return;
  for (const m of o.move ?? []) {
    const i = findIn(list, m.id);
    if (i < 0) continue;
    const [e] = list.splice(i, 1);
    if (m.after === undefined) list.unshift(e!);
    else {
      const j = findIn(list, m.after);
      list.splice(j < 0 ? i : j + 1, 0, e!);
    }
  }
  for (const id of o.show ?? []) {
    const i = findIn(list, id);
    if (i >= 0) list[i]!.hidden = false;
  }
  for (const id of o.hide ?? []) {
    const i = findIn(list, id);
    if (i >= 0) list[i]!.hidden = true;
  }
}

/** A card without its id: what a card is, wherever it is kept. */
export function bare(c: LayerCard): LayerCard {
  const { id: _, ...rest } = c;
  void _;
  return rest as LayerCard;
}

/** A layer's changes to a list of cards, as layer number `n`. */
export function applyCards(list: Entry[], ch: CardChanges | undefined, n: number, order = true) {
  if (!ch) return;
  for (const [k, c] of Object.entries(ch.change ?? {})) {
    const i = findIn(list, k);
    if (i >= 0) list[i]!.card = bare(c);
  }
  for (const c of ch.add ?? []) if (c.id) list.push({ id: c.id, card: bare(c), hidden: false, from: n });
  if (order) applyOrder(list, ch);
}

/** A list merged over the layers: each gives its changes for the list. */
export function mergeList(generated: Entry[], changes: (CardChanges | undefined)[]): Entry[] {
  const list = generated.map((e) => ({ ...e }));
  changes.forEach((ch, n) => applyCards(list, ch, n));
  return list;
}

/** The floors and a floor's rooms over the layers: moves of what is in this list. */
export function mergeOrder(ids: string[], layers: Layer[]): Entry[] {
  const list: Entry[] = ids.map((id) => ({ id, hidden: false, from: -1 }));
  for (const l of layers) {
    const o = l.rooms;
    if (!o) continue;
    applyOrder(list, { move: (o.move ?? []).filter((m) => findIn(list, m.id) >= 0), hide: o.hide, show: o.show });
  }
  return list;
}

/** What the last layer that has it says, of the favourites, the status lines, the badges and when they show, "Often used now", the rooms as cards and the picture behind the screen (null: none). */
export function last<K extends 'favourites' | 'status_lines' | 'badges' | 'badges_when' | 'often_used' | 'room_cards' | 'background'>(layers: Layer[], k: K): Layer[K] | undefined {
  for (let i = layers.length - 1; i >= 0; i--) if (layers[i]![k] !== undefined) return layers[i]![k];
  return undefined;
}

/** How the app looks over the layers: each field as the last layer that says it. */
export function mergeLook(layers: Layer[]): NonNullable<Layer['look']> {
  return Object.assign({}, ...layers.map((l) => l.look ?? {})) as NonNullable<Layer['look']>;
}

/** A layer with these fields of its look changed; a field left undefined is said by the layers below again. */
export function withLook(l: Layer, patch: Partial<NonNullable<Layer['look']>>): Layer {
  const next = { ...l.look, ...patch } as Record<string, unknown>;
  for (const k of Object.keys(next)) if (next[k] === undefined) delete next[k];
  if (Object.keys(next).length) l.look = next as NonNullable<Layer['look']>;
  else delete l.look;
  return l;
}

/** What the last layer that says gives a place, of when its section shows and its status line. */
export function placeLast<K extends 'when' | 'status'>(layers: Layer[], place: string, k: K): CardChanges[K] | undefined {
  for (let i = layers.length - 1; i >= 0; i--) {
    const v = layers[i]!.places?.[place]?.[k];
    if (v !== undefined) return v;
  }
  return undefined;
}

/** A page as the layers make it. */
export interface MergedPage {
  id: string;
  name: string;
  icon: string;
  /** When it shows: the last layer's that says; null or none, always. */
  when?: LayerPage['when'];
  /** The picture behind it: the last layer's that says; null for none, the home screen's when none says. */
  background?: LayerPage['background'];
  hidden: boolean;
  /** The layer that added it. */
  from: number;
}

/** The pages over the layers: their names, icons and order, hidden ones marked. */
export function mergePages(layers: Layer[]): MergedPage[] {
  let pages: MergedPage[] = [];
  layers.forEach((l, n) => {
    for (const p of l.pages ?? []) {
      const at = pages.find((x) => x.id === p.id);
      if (at) {
        if (p.name !== undefined) at.name = p.name;
        if (p.icon !== undefined) at.icon = p.icon;
        if (p.when !== undefined) at.when = p.when;
        if (p.background !== undefined) at.background = p.background;
      } else
        pages.push({
          id: p.id,
          name: p.name ?? '',
          icon: p.icon ?? '',
          ...(p.when !== undefined ? { when: p.when } : {}),
          ...(p.background !== undefined ? { background: p.background } : {}),
          hidden: false,
          from: n,
        });
    }
    if (l.page_order) {
      const list: Entry[] = pages.map((p) => ({ id: p.id, hidden: p.hidden, from: p.from }));
      applyOrder(list, l.page_order);
      pages = list.map((e) => ({ ...pages.find((p) => p.id === e.id)!, hidden: e.hidden }));
    }
  });
  return pages;
}

/** A page's changes in each layer. */
export const pageChanges = (layers: Layer[], id: string): (CardChanges | undefined)[] => layers.map((l) => l.pages?.find((p) => p.id === id));
