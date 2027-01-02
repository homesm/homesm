// A page of the home screen as others put it on theirs
// (docs/contracts/pages.md), without drawing anything: what a page becomes
// when it is shared, a named blank for each thing of the home its cards
// name, with what is left out; what fits a blank here; and the cards of a
// page whose blanks are filled. Whether the page is one is the core's to say.
import type { CardPart, Device, MadeCard, Part, Place, SharedPage } from '../../api/types';
import { cameraParts } from '../../camera/parts';
import { compare } from '../../text/format';
import { deviceName, partName } from '../../text/names';
import { resolve, tileRefOf, type Card, type CardType, type Placed } from '../cards';
import { bare, type MergedPage } from '../layers';
import { deviceById, floorGroups, has, homePlace, partKind, placeById, rooms, switchGroups, tilesOf } from '../model';
import { sectionDevices } from '../cards';
import { measuresEnergy } from './options-glance';
import { offers, partFitting, shownDevices } from './values';

export type PageDoc = SharedPage['document'];
export type Blank = NonNullable<PageDoc['blanks']>[number];
type Filled = { blank: string };
/** A card, or a part of one, as JSON. */
type Obj = Record<string, unknown>;

/** What is not shared with a page, each said in a sentence (`pages.left.<it>`). */
export const LEFT = ['chat', 'picture', 'own_card', 'web', 'gone', 'people', 'open_page', 'things', 'page_when'] as const;
export type Left = (typeof LEFT)[number];

/** A blank with what it is here, which its author names for others. */
export interface DraftBlank extends Blank {
  was: string;
}

export interface Draft {
  blanks: DraftBlank[];
  cards: Obj[];
  left: Left[];
}

/** The longest name of a page, a blank and a card. */
const NAME = 60;
/** A card's types that show one device of a certain sort: the part is the one that fits. */
const FITTED: Partial<Record<CardType, 'forecast' | 'media' | 'thermostat' | 'list' | 'camera'>> = { forecast: 'forecast', media: 'media', thermostat: 'thermostat', list: 'list', chores: 'list', camera: 'camera' };

/** Whether others can open a web page: over https, at a name of the internet's. */
export function openToAll(url: string): boolean {
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    return false;
  }
  const host = u.hostname.replace(/\.$/, '');
  return u.protocol === 'https:' && !u.username && !u.password && /\.[a-z][a-z0-9-]*$/i.test(host) && !/\.(local|localhost|lan|home|internal|intranet|home\.arpa)$/i.test(host);
}

/** A device's part named as a person knows it: the part too where the device alone does not say it. */
function thingName(d: Device, p: Part): string {
  const tiles = tilesOf(d);
  return tiles.length === 1 && tiles[0]!.part.id === p.id ? deviceName(d) : `${deviceName(d)} · ${partName(d, p)}`;
}

/** What a page becomes when it is shared: its cards with blanks, hidden ones out. `names` names a routine or a scene. */
export function draftOf(page: Pick<MergedPage, 'when' | 'background'>, placed: Placed[], names: (type: 'routine' | 'scene', id: string) => string | undefined): Draft {
  const blanks = new Map<string, DraftBlank>();
  const taken = new Set<string>();
  const left = new Set<Left>();

  const blank = (key: string, type: Blank['type'], was: string, kind?: string): Filled => {
    let b = blanks.get(key);
    if (!b) {
      const base = (kind ?? type).slice(0, 28);
      let id = base;
      for (let n = 2; taken.has(id); n++) id = `${base}_${n}`;
      taken.add(id);
      b = { id, type, name: [...was.trim()].slice(0, NAME).join('').trim() || id, was, ...(kind ? { kind } : {}) };
      blanks.set(key, b);
    }
    return { blank: b.id };
  };
  const device = (id: string, part?: string, type?: CardType): Filled | undefined => {
    const d = deviceById.value.get(id);
    const fitted = type && FITTED[type];
    const p = d && (part ? d.parts.find((x) => x.id === part) : ((fitted && partFitting(fitted, d)) ?? resolve({ device: id })?.part));
    return d && p && blank(`${d.id}/${p.id}`, 'device', thingName(d, p), partKind(d, p));
  };
  const place = (id: string): Filled | undefined => {
    const p = placeById.value.get(id);
    return p && blank(id, 'place', p.name);
  };
  const run = (o: Obj): Obj | undefined => {
    for (const k of ['routine', 'scene'] as const) {
      const id = o[k];
      if (typeof id !== 'string') continue;
      const name = names(k, id);
      return name === undefined ? undefined : { ...o, [k]: blank(`${k}/${id}`, k, name) };
    }
    return o;
  };
  /** A condition with blanks; undefined when it names a person or a group, or a device that is gone. */
  const when = (c: Obj): Obj | undefined => {
    if ('person' in c || 'group' in c) return undefined;
    if (c.value) {
      const { device: id, part, ...rest } = c.value as Obj;
      const f = device(id as string, part as string | undefined);
      return f && { value: { device: f, ...rest } };
    }
    for (const k of ['all', 'any']) {
      if (!c[k]) continue;
      const list = (c[k] as Obj[]).map(when);
      return list.some((x) => !x) ? undefined : { [k]: list };
    }
    return c;
  };

  const shared = (p: Placed): Obj | undefined => {
    const card = bare(p.card as Parameters<typeof bare>[0]) as Obj & { type: CardType; device?: string; part?: string; place?: string; options?: Obj };
    const { id: _id, device: d, part, place: at, options: opts, when: cond, tap, hold, ...out } = card as Obj & typeof card;
    void _id;
    const options: Obj | undefined = opts && structuredClone(opts);
    const no = (why: Left) => (left.add(why), undefined);
    switch (card.type) {
      case 'chat':
        return no('chat');
      case 'picture':
        return no('picture');
      case 'web':
        if (!openToAll(String(options?.url))) return no('web');
        break;
      case 'marketplace': {
        if (String(options?.item).startsWith('my_home.')) return no('own_card');
        const slots = Object.entries((options?.devices ?? {}) as Record<string, CardPart[]>).flatMap(([slot, list]) => {
          const there = list.flatMap((c) => device(c.device, c.part) ?? []);
          return there.length ? [[slot, there]] : [];
        });
        if (options) {
          delete options.devices;
          if (slots.length) options.devices = Object.fromEntries(slots);
        }
        break;
      }
      case 'button': {
        const r = run(options ?? {});
        if (!r) return no('gone');
        Object.assign(options!, r);
        break;
      }
      case 'agenda':
        if (options && Object.keys(options).some((k) => k !== 'days' && k !== 'items')) {
          for (const k of Object.keys(options)) if (k !== 'days' && k !== 'items') delete options[k];
          left.add('things');
        }
        break;
      case 'plan':
        if (at) left.add('things');
        break;
    }
    const spec = d ? (p.spec ?? resolve({ device: d, ...(part ? { part } : {}) })) : undefined;
    if (d) {
      const f = device(d, part ?? (card.type === 'device' ? spec?.part.id : undefined), card.type);
      if (!f) return no('gone');
      out.device = f;
    }
    const whole = at === homePlace.value?.id;
    if (at && card.type !== 'plan' && !(whole && (card.type === 'activity' || card.type === 'filter'))) {
      const f = place(at);
      if (!f) return no('gone');
      out.place = f;
    } else if (!at && (card.type === 'room' || card.type === 'group')) return no('gone');
    if (options?.show && card.type === 'device') {
      const own = part ?? spec?.part.id;
      const show = (options.show as Obj[]).filter((v) => !v.part || v.part === own).map(({ part: _p, ...v }) => (void _p, v));
      if (show.length < (options.show as Obj[]).length) left.add('things');
      if (show.length) options.show = show;
      else delete options.show;
    }
    if (options?.more) {
      const more = (options.more as (Obj & CardPart)[]).flatMap(({ device: x, part: y, ...v }) => {
        const f = device(x, y);
        return f ? [{ device: f, ...v }] : [];
      });
      if (more.length) options.more = more;
      else delete options.more;
    }
    if (options && Object.keys(options).length) out.options = options;
    if (cond) {
      const c = when(cond as Obj);
      if (c) out.when = c;
      else left.add('people');
    }
    for (const [k, a] of [['tap', tap], ['hold', hold]] as const) {
      if (!a) continue;
      const does = a as Obj;
      if (does.action === 'page') {
        left.add('open_page');
        continue;
      }
      const r = run(does);
      if (r) out[k] = r;
    }
    return out;
  };

  const cards: Obj[] = [];
  const own = new Set<string>();
  for (const p of placed) {
    if (p.hidden) continue;
    const c = shared(p);
    if (!c) continue;
    // A page shows a device's own card once.
    const key = c.type === 'device' ? (c.device as Filled).blank : '';
    if (key && own.has(key)) continue;
    own.add(key);
    cards.push(c);
  }
  if (page.background) left.add('picture');
  if (page.when) left.add('page_when');
  // Those of a card that was left out after all go with it.
  const used = new Set<string>();
  eachUse(cards, (id) => used.add(id));
  return { blanks: [...blanks.values()].filter((b) => used.has(b.id)), cards, left: LEFT.filter((x) => left.has(x)) };
}

/** How a card uses a blank. */
type Use =
  | { as: 'tile' }
  | { as: 'fits'; type: 'forecast' | 'media' | 'thermostat' | 'list' | 'camera' }
  | { as: 'value'; capability: string; value: string }
  | { as: 'slot'; item: string; slot: string }
  | { as: 'energy' }
  | { as: 'room' }
  | { as: 'group'; kind: string }
  | { as: 'any' };

/** Every use of a blank in a page's cards, in order. */
function eachUse(cards: Obj[], f: (blank: string, use: Use) => void) {
  const of = (v: unknown, use: Use) => {
    const id = (v as Filled | undefined)?.blank;
    if (id) f(id, use);
  };
  const valueOf = (o: Obj): Use => ({ as: 'value', capability: String(o.capability), value: String(o.value) });
  const condition = (c: Obj | undefined) => {
    if (!c) return;
    if (c.value) of((c.value as Obj).device, valueOf(c.value as Obj));
    for (const k of ['all', 'any']) for (const x of (c[k] as Obj[] | undefined) ?? []) condition(x);
  };
  for (const c of cards) {
    const type = c.type as CardType;
    const options = (c.options ?? {}) as Obj;
    const fitted = FITTED[type];
    of(c.device, type === 'graph' || type === 'gauge' ? valueOf(options) : type === 'energy' ? { as: 'energy' } : fitted ? { as: 'fits', type: fitted } : { as: 'tile' });
    of(c.place, type === 'room' ? { as: 'room' } : type === 'group' ? { as: 'group', kind: String(options.kind) } : { as: 'any' });
    of(options.routine, { as: 'any' });
    of(options.scene, { as: 'any' });
    for (const v of (options.more as Obj[] | undefined) ?? []) of(v.device, valueOf(v));
    for (const [slot, list] of Object.entries((options.devices ?? {}) as Record<string, Filled[]>)) for (const v of list) of(v, { as: 'slot', item: String(options.item), slot });
    condition(c.when as Obj | undefined);
    for (const a of [c.tap, c.hold] as (Obj | undefined)[]) {
      of(a?.routine, { as: 'any' });
      of(a?.scene, { as: 'any' });
    }
  }
}

/** Something of this home a blank may be: a device's part, a place, a routine or a scene by its id. */
export interface Choice {
  value: string;
  label: string;
  /** A device of the kind the blank's was. */
  same: boolean;
}
/** What was chosen for each blank, by its id; none, or '', where it is left out. */
export type Chosen = Record<string, string | undefined>;
export interface Runs {
  id: string;
  name: string;
}

const CAP = { media: 'media_playback', thermostat: 'thermostat', list: 'list' } as const;

function partDoes(d: Device, p: Part, use: Use, made: MadeCard[]): boolean {
  switch (use.as) {
    case 'tile':
      return tilesOf(d).some((s) => s.part.id === p.id);
    case 'fits':
      if (use.type === 'camera') return cameraParts(d).some((x) => x.id === p.id);
      return use.type === 'forecast' ? has(p, 'weather') || has(p, 'solar_forecast') : has(p, CAP[use.type]);
    case 'value':
      return offers(p, use.capability, use.value);
    case 'slot': {
      const needs = made.find((c) => c.item === use.item)?.document.devices?.find((s) => s.id === use.slot);
      return !needs || has(p, needs.capability);
    }
    case 'energy':
      return measuresEnergy(d) && (tilesOf(d)[0]?.part.id ?? d.parts[0]?.id) === p.id;
    default:
      return true;
  }
}

/** What fits a blank in this home: devices of its kind first, each by name. */
export function choicesOf(doc: PageDoc, blank: Blank, home: { routines: Runs[]; scenes: Runs[]; made: MadeCard[] }): Choice[] {
  const uses: Use[] = [];
  eachUse(doc.cards as Obj[], (id, use) => id === blank.id && uses.push(use));
  if (blank.type === 'routine' || blank.type === 'scene') return (blank.type === 'routine' ? home.routines : home.scenes).map((x) => ({ value: x.id, label: x.name, same: false }));
  if (blank.type === 'place') {
    const floors = floorGroups.value.flatMap((g) => (g.floor ? [g.floor] : []));
    const all: Place[] = [...(homePlace.value ? [homePlace.value] : []), ...floors, ...rooms.value];
    return all
      .filter((p) => uses.every((u) => (u.as === 'room' ? p.type === 'room' : u.as !== 'group' || switchGroups(sectionDevices(p.id)).some((g) => g.kind === u.kind))))
      .map((p) => ({ value: p.id, label: p.name, same: false }));
  }
  const found = shownDevices().flatMap((d) => {
    const parts = d.parts.filter((p) => uses.every((u) => partDoes(d, p, u, home.made)));
    return parts.map((p) => ({ value: `${d.id}/${p.id}`, label: parts.length > 1 ? thingName(d, p) : deviceName(d), same: !!blank.kind && partKind(d, p) === blank.kind }));
  });
  return found.sort((a, b) => Number(b.same) - Number(a.same) || compare(a.label, b.label));
}

/** The choice made already: the one of the blank's kind, or the one that fits at all. */
export function onlyOne(list: Choice[]): string | undefined {
  const same = list.filter((c) => c.same);
  return (same.length === 1 ? same[0] : list.length === 1 ? list[0] : undefined)?.value;
}

/** The cards of a page with its blanks filled, as a screen has them; a card that needs a blank left out is left out. */
export function filledCards(doc: PageDoc, chosen: Chosen): Card[] {
  const picked = (v: unknown): string | undefined => chosen[(v as Filled).blank] || undefined;
  const part = (v: unknown): { device: string; part: string } | undefined => {
    const x = picked(v);
    const d = x && deviceById.value.get(x.slice(0, x.indexOf('/')));
    return d ? { device: d.id, part: x.slice(x.indexOf('/') + 1) } : undefined;
  };
  const when = (c: Obj): Obj | undefined => {
    if (c.value) {
      const { device: f, ...rest } = c.value as Obj;
      const at = part(f);
      return at && { value: { ...at, ...rest } };
    }
    for (const k of ['all', 'any']) {
      if (!c[k]) continue;
      const list = (c[k] as Obj[]).map(when);
      return list.some((x) => !x) ? undefined : { [k]: list };
    }
    return c;
  };
  const own = new Set<string>();
  return (doc.cards as Obj[]).flatMap((card) => {
    const { device: d, place, options: opts, when: cond, tap, hold, ...out } = structuredClone(card);
    const type = card.type as CardType;
    const options = opts as Obj | undefined;
    if (d) {
      const at = part(d);
      const device = at && deviceById.value.get(at.device);
      if (!device) return [];
      if (type === 'device') {
        const spec = resolve(at);
        if (!spec || own.has(spec.key)) return [];
        own.add(spec.key);
        Object.assign(out, tileRefOf(spec));
        const show = ((options?.show ?? []) as { capability: string; value: string }[]).filter((v) => offers(spec.part, v.capability, v.value));
        if (show.length) options!.show = show;
        else if (options) delete options.show;
      } else if (type === 'forecast' || type === 'list' || type === 'chores' || type === 'energy' || (type === 'camera' && cameraParts(device).length === 1)) out.device = at.device;
      else Object.assign(out, at);
    }
    if (place) {
      const id = picked(place);
      if (!id) return [];
      out.place = id;
    }
    if (options) {
      if (type === 'button')
        for (const k of ['routine', 'scene']) {
          if (!options[k]) continue;
          const id = picked(options[k]);
          if (!id) return [];
          options[k] = id;
        }
      if (options.more) {
        const more = (options.more as Obj[]).flatMap(({ device: f, ...v }) => {
          const at = part(f);
          return at ? [{ ...at, ...v }] : [];
        });
        if (more.length) options.more = more;
        else delete options.more;
      }
      if (options.devices) {
        const slots = Object.entries(options.devices as Record<string, Filled[]>).flatMap(([slot, list]) => {
          const there = list.flatMap((f) => part(f) ?? []);
          return there.length ? [[slot, there]] : [];
        });
        // A card made by others stays while one of its devices is chosen.
        if (!slots.length) return [];
        options.devices = Object.fromEntries(slots);
      }
      if (Object.keys(options).length) out.options = options;
    }
    if (cond) {
      const c = when(cond as Obj);
      if (!c) return [];
      out.when = c;
    }
    for (const [k, a] of [['tap', tap], ['hold', hold]] as [string, Obj | undefined][]) {
      if (!a) continue;
      const run = (['routine', 'scene'] as const).find((x) => a[x]);
      const id = run && picked(a[run]);
      if (!run) out[k] = a;
      else if (id) out[k] = { ...a, [run]: id };
    }
    return [out as unknown as Card];
  });
}

/** The web sites a page shows, and the cards made by others it needs, each once. */
export const sitesOf = (doc: PageDoc): string[] => [...new Set((doc.cards as Obj[]).flatMap((c) => (c.type === 'web' ? [String((c.options as Obj).url)] : [])))];
export const needsCards = (doc: PageDoc): string[] => [...new Set((doc.cards as Obj[]).flatMap((c) => (c.type === 'marketplace' ? [String((c.options as Obj).item)] : [])))];
