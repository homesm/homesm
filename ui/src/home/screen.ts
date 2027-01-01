// The home screen's layers: the home's, the group's whose screen the person
// follows (and, through them, what everyone sees) and the person's own,
// which holds only what they changed (layers.ts merges them over the
// generated screen). One answer brings them all (`/people/{id}/screen`); a
// wall panel known to the hub reads its own and the home's
// (`/panels/{id}/screen`); without a person, the home's alone. Editing
// changes one layer (home/edit/): the person's own, or, for an
// administrator with more options, another's ("Edit the screen for…": a
// person, a group, a panel, everyone). A layer may keep a layout of its own
// for a kind of screen (`screens.phone`, `wide`, `panel`): that kind of
// screen shows it, and edits it, in place of the rest of the layer.
import { computed, effect, signal } from '@preact/signals';
import { api, ApiError, away } from '../api/client';
import type { Place, Screen } from '../api/types';
import { showLook } from '../state/look';
import { onTopic } from '../state/live';
import { panel } from '../state/panel';
import { session } from '../state/system';
import { toast } from '../state/toasts';
import { errorText } from '../state/errors';
import { t } from '../text/t';
import type { TileSpec } from './model';
import { emptyLayer, findIn, last, mergeLook, mergeOrder, mergePages, type Entry, type Layer } from './layers';
import { screenKind } from './when';

/** Whose layer is shown and edited: a person's, a group's, a wall panel's, or the home's. */
export type Whose = { kind: 'person' | 'group' | 'panel'; id: string; name?: string } | { kind: 'home'; id?: undefined; name?: string };
/** The kinds of screen a layer keeps a layout of its own for. */
export type ScreenKind = 'phone' | 'wide' | 'panel';

/** Another's layer an administrator is editing ("Edit the screen for…"); null for one's own. */
export const editingFor = signal<Whose | null>(null);
/** The kind of screen the layers are shown for: a panel's are a panel's wherever they are edited. */
export const viewKind = computed<ScreenKind>(() => (editingFor.value?.kind === 'panel' ? 'panel' : screenKind()));

/** The layers under the edited one, in order (the home's first), and that one, as they are kept. */
export const belowKept = signal<Layer[]>([]);
const kept = signal<Layer>(emptyLayer());

/** A layer as a kind of screen shows it: its layout for that kind, else the rest of it. A layout that says no look has the rest's. */
export function asShown(l: Layer, kind: ScreenKind): Layer {
  const own = l.screens?.[kind];
  if (own) return { ...(l.look ? { look: l.look } : {}), ...own, format: l.format };
  const { screens: _, ...rest } = l;
  void _;
  return rest as Layer;
}

/** `view` put back where `l` keeps the layout of this kind of screen. */
function putShown(l: Layer, kind: ScreenKind, view: Layer): Layer {
  const { format: _f, screens: _s, ...layout } = view;
  void _f;
  void _s;
  // The rest's look, which the layout was shown with, is not made its own.
  if (l.screens?.[kind] && JSON.stringify(layout.look) === JSON.stringify(l.look)) delete layout.look;
  if (l.screens?.[kind]) return { ...l, screens: { ...l.screens, [kind]: layout } };
  return { ...layout, format: l.format, ...(l.screens ? { screens: l.screens } : {}) } as Layer;
}

/** The layers under the edited one, as this kind of screen shows them. */
export const below = computed(() => belowKept.value.map((l) => asShown(l, viewKind.value)));
/** The edited layer, as this kind of screen shows it: only what it changed. */
export const mine = computed(() => asShown(kept.value, viewKind.value));
/** Whether the edited layer is on the hub. */
export const screenOwn = signal(false);
/** The group whose screen the person follows, when one does. */
export const screenGroup = signal<string | undefined>(undefined);
/** Every layer in order, the edited one last. */
export const layers = computed(() => [...below.value, mine.value]);
/** Whether the layers have been read (or found missing): until then nothing is offered. */
export const screenLoaded = signal(false);
/** Arrange mode: cards and rooms show controls to move, hide and star them. */
export const arranging = signal(false);
const changed = signal(false);

/** Whether the edited layer keeps a layout of its own for this kind of screen. */
export const ownLayout = computed(() => !!kept.value.screens?.[viewKind.value]);
/** The edited layer whole, every kind of screen's layout in it. */
export const keptWhole = () => kept.peek();
/**
 * The home's layer as "Use for everyone" makes it of `layer` (this kind of
 * screen's, put where saveForEveryone puts it: where the home keeps this
 * kind's layout), as a kind of screen shows it; with no kind, its layout for
 * every kind without one of its own.
 */
export const homeShown = (layer: Layer, kind?: ScreenKind) => {
  const home = putShown(belowKept.peek()[0] ?? emptyLayer(), viewKind.peek(), layer);
  return kind ? asShown(home, kind) : asShown({ ...home, screens: undefined }, 'phone');
};

/** What the top of the screen shows: the status lines and the badges, as the last layer that says. */
export const top = computed(() => ({ status_lines: last(layers.value, 'status_lines'), badges: last(layers.value, 'badges') }));
/** "Often used now" and the rooms as cards, as the last layer that says; undefined when none does (they are then offered). */
export const glance = computed(() => ({ often_used: last(layers.value, 'often_used'), room_cards: last(layers.value, 'room_cards') }));

/** The picture behind the home screen, the rooms' pages and the pages without one of their own; null for none. */
export const background = computed(() => last(layers.value, 'background') ?? null);

// The look the layers say, once they are read: another's while their screen is edited. The browser keeps its own reader's for the next first paint.
effect(() => {
  if (screenLoaded.value) showLook(mergeLook(layers.value), !away && !editingFor.value);
});

/** Whose layer is edited now: another's, the panel's this browser is, or the person's own. */
function target(): Whose | null {
  const other = editingFor.peek();
  if (other) return other;
  const p = panel.peek();
  if (p?.id) return { kind: 'panel', id: p.id };
  const me = session.peek()?.person.id;
  return me ? { kind: 'person', id: me } : null;
}

/** Whether the person's own layer is the one edited. */
export const editingOwn = computed(() => !editingFor.value && !panel.value?.id);

let loaded = false;
/** Reads the layers once per page load. */
export function ensureScreen() {
  if (loaded) return;
  loaded = true;
  void loadScreen();
}

export async function loadScreen() {
  await readLayers();
  screenLoaded.value = true;
}

/** Whether a page an AI assistant drafted may wait for the person: Drafts.tsx is loaded then, and reads it. */
export const pageDrafts = signal(false);
/** When the drafts of the person change: the topic `screens` names them as the owner. */
export const onDrafts = (f: () => void) =>
  onTopic('screens', (m) => {
    if ((m.data as { owner?: string } | null)?.owner === `drafts:${session.peek()?.person.id}`) f();
  });
onDrafts(() => (pageDrafts.value = true));

function took(r: { screen: Screen; own: boolean; layers: { screen: Screen }[]; group?: string; drafts?: number }) {
  belowKept.value = r.layers.map((l) => l.screen);
  kept.value = r.screen;
  screenOwn.value = r.own;
  screenGroup.value = r.group;
  changed.value = false;
  if (r.drafts) pageDrafts.value = true;
}

async function readLayers() {
  const w = target();
  try {
    if (w?.kind === 'person') return took(await api.personScreen(w.id));
    if (w?.kind === 'group') return took(await api.groupScreen(w.id));
    if (w?.kind === 'panel') return took(await api.panelScreen(w.id));
    if (w?.kind === 'home') {
      took({ screen: await api.homeScreen(), own: true, layers: [] });
      return;
    }
  } catch (e) {
    if (!(e instanceof ApiError) || (e.status !== 404 && e.status !== 403)) return;
  }
  try {
    took({ screen: emptyLayer(), own: false, layers: [{ screen: await api.homeScreen() }] });
  } catch {
    /* no layer: the generated screen */
  }
}

/**
 * Edits another's layer, or one's own again (null): an administrator's
 * "Edit the screen for…". Whatever was being edited is saved first.
 */
export async function editFor(w: Whose | null) {
  await saveScreen(true);
  editingFor.value = w;
  await loadScreen();
}

/** Saves a choice of the person's own layer at once, outside editing (an offer answered). */
export function chooseMine(f: (l: Layer) => Layer) {
  changeMine(f);
  void saveScreen(true);
}

/** Changes the edited layer as this kind of screen shows it, to be saved: `f` gets a copy (home/edit). */
export function changeMine(f: (l: Layer) => Layer) {
  const kind = viewKind.peek();
  kept.value = putShown(kept.peek(), kind, f(structuredClone(mine.peek())));
  changed.value = true;
}

/**
 * Gives this kind of screen a layout of its own in the edited layer, a copy
 * of the rest as it is now ("Use its own layout here"), or takes it away,
 * so that it shows the same as the other kinds again.
 */
export function useOwnLayout(on: boolean) {
  const kind = viewKind.peek();
  const l = structuredClone(kept.peek());
  if (on) {
    const { format: _f, screens: _s, ...layout } = l;
    void _f;
    void _s;
    l.screens = { ...l.screens, [kind]: layout };
  } else if (l.screens) {
    delete l.screens[kind];
    if (!Object.keys(l.screens).length) delete l.screens;
  }
  kept.value = l;
  changed.value = true;
}

/** Whether a layer changes nothing. */
export const isEmpty = (l: Layer) => Object.keys(l).every((k) => k === 'format');

/** Saves `l` as `w`'s layer; answers it as it is kept. */
function put(w: Whose, l: Layer, keepalive = false): Promise<Screen> {
  if (w.kind === 'person') return api.putPersonScreen(w.id, l, keepalive);
  if (w.kind === 'group') return api.putGroupScreen(w.id, l, keepalive);
  if (w.kind === 'panel') return api.putPanelScreen(w.id, l, keepalive);
  return api.putHomeScreen(l);
}

/** Drops `w`'s layer: the home's is an empty one. */
async function drop(w: Whose) {
  if (w.kind === 'person') await api.dropPersonScreen(w.id);
  else if (w.kind === 'group') await api.dropGroupScreen(w.id);
  else if (w.kind === 'panel') await api.dropPanelScreen(w.id);
  else await api.putHomeScreen(emptyLayer());
}

/** Saves the edited layer; one that changes nothing is dropped. Answers whether the hub has it as it is. */
export async function saveScreen(quiet = false): Promise<boolean> {
  const w = target();
  if (!w || !changed.peek()) return !!w;
  try {
    if (isEmpty(kept.peek())) {
      if (screenOwn.peek()) await drop(w);
      screenOwn.value = false;
    } else {
      kept.value = await put(w, kept.peek());
      screenOwn.value = true;
    }
    changed.value = false;
    if (!quiet) toast({ tone: 'ok', text: t('arrange.saved') });
    return true;
  } catch (e) {
    toast({ tone: 'warn', text: t('arrange.save_failed'), detail: errorText(e) });
    return false;
  }
}

/**
 * Saves the edited layer as the page is hidden or left while editing: a
 * request the browser finishes after the page has gone.
 */
export function saveOnLeave() {
  const w = target();
  if (!w || !changed.peek() || isEmpty(kept.peek())) return;
  changed.value = false;
  put(w, kept.peek(), true).then(
    () => (screenOwn.value = true),
    () => (changed.value = true),
  );
}

/**
 * Drops the edited layer but for a person's own choice of "Often used now"
 * and of a look, which are theirs and no arrangement, and what `keep` holds
 * (their Chat cards): kept as a layer of those alone.
 */
async function dropMine(w: Whose, keep = emptyLayer()) {
  const { often_used: often, look } = kept.peek();
  if (w.kind === 'person' && (often !== undefined || look || !isEmpty(keep))) {
    kept.value = await put(w, { ...keep, ...(often !== undefined ? { often_used: often } : {}), ...(look ? { look } : {}) });
    screenOwn.value = true;
    return;
  }
  if (screenOwn.peek()) await drop(w);
  kept.value = emptyLayer();
  screenOwn.value = false;
}

/** Makes `layer` (the home's and the person's in one, as this kind of screen shows it) the home's; the person follows it, keeping what `keep` holds. */
export async function saveForEveryone(layer: Layer, keep?: Layer) {
  const w = target();
  try {
    const home = belowKept.peek()[0] ?? emptyLayer();
    belowKept.value = [await api.putHomeScreen(putShown(home, viewKind.peek(), layer)), ...belowKept.peek().slice(1)];
    if (w) await dropMine(w, keep).catch(() => undefined);
    else kept.value = emptyLayer();
    changed.value = false;
    toast({ tone: 'ok', text: t('arrange.saved_everyone') });
  } catch (e) {
    toast({ tone: 'warn', text: t('arrange.save_failed'), detail: errorText(e) });
  }
}

/** Drops the edited layer; the screen below it is shown again. */
export async function resetScreen() {
  const w = target();
  if (!w) return;
  try {
    await dropMine(w);
    changed.value = false;
    await loadScreen();
    toast({ tone: 'ok', text: t('arrange.reset_done') });
  } catch (e) {
    toast({ tone: 'warn', text: errorText(e) });
  }
}

export async function finishArranging() {
  arranging.value = false;
  await saveScreen();
  // Done with another's screen: one's own again.
  if (editingFor.peek()) await editFor(null);
}

// ---- devices' cards ----

/** A device's card's id: the device's, or `<device>/<part>` for a device with a card per part. */
export const tileId = (s: TileSpec, many: boolean) => (many ? `${s.device.id}/${s.part.id}` : s.device.id);
/** Whether an id names this tile. */
export const names = (id: string, s: TileSpec) => findIn([{ id: s.key, device: s.device.id, part: s.part.id, hidden: false, from: -1 }], id) === 0;

/** The favourites as the last layer that has them gives them: devices' card ids and cards. */
export const favourites = computed(() => last(layers.value, 'favourites') ?? []);

/** Types of card that are a device's own (cards.ts's OWN). */
const OWN_TYPES = new Set(['device', 'forecast', 'media', 'thermostat', 'list']);
type Favourite = NonNullable<Layer['favourites']>[number];
/** Whether a favourite shows this tile: its card by id, or a card of its own of the device. */
const showsTile = (f: Favourite, s: TileSpec) => (typeof f === 'string' ? names(f, s) : OWN_TYPES.has(f.type) && f.device === s.device.id && (!f.part || f.part === s.part.id));

export function isFavourite(s: TileSpec): boolean {
  return favourites.value.some((f) => showsTile(f, s));
}

/** Stars a device's card or takes its star off (and any card of its own of it among the favourites), in the edited layer. */
export function toggleFavourite(s: TileSpec, many: boolean, save = false) {
  const list = favourites.peek();
  const on = list.some((f) => showsTile(f, s));
  const next = on ? list.filter((f) => !showsTile(f, s)) : [...list, tileId(s, many)];
  changeMine((l) => {
    if (JSON.stringify(next) === JSON.stringify(last(below.peek(), 'favourites') ?? [])) delete l.favourites;
    else l.favourites = next;
    return l;
  });
  if (save) void saveScreen(true);
}

// ---- rooms, floors and pages ----

/** Rooms of a floor in the layers' order; hidden ones only while arranging. */
export function arrangeRooms(rooms: Place[]): { room: Place; hidden: boolean }[] {
  const by = new Map(rooms.map((r) => [r.id, r]));
  const out = mergeOrder(
    rooms.map((r) => r.id),
    layers.value,
  ).map((e: Entry) => ({ room: by.get(e.id)!, hidden: e.hidden }));
  return arranging.value ? out : out.filter((x) => !x.hidden);
}

/** The floors in the layers' order. */
export function arrangeFloors<T extends { floor?: Place }>(groups: T[]): T[] {
  const floors = groups.filter((g) => g.floor);
  const order = mergeOrder(
    floors.map((g) => g.floor!.id),
    layers.value,
  );
  return [...groups.filter((g) => !g.floor), ...order.map((e) => floors.find((g) => g.floor!.id === e.id)!)];
}

/** The pages over the layers; hidden ones only while arranging. */
export const pages = computed(() => mergePages(layers.value).filter((p) => arranging.value || !p.hidden));
export const pageOf = (id: string | undefined) => (id ? mergePages(layers.value).find((p) => p.id === id) : undefined);
