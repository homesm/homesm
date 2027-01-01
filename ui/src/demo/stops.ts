// The stops of the demo's tour (demo/Tour.tsx): where each one leads in the home this demo shows. A stop
// is found by what does not change between two demos: a rule's id, a device's id within the simulated
// module, a list's or conversation's kind, a home's name. One whose target is not there, or that the
// person looked as may not open, is left out, so the tour fits the small built-in home and the family's.
import { api, here, request } from '../api/client';
import type { AutomationEntry, Device, HomeCard, Menu, Place } from '../api/types';
import type { IconName } from '../kit/icons';
import { chatShown } from '../state/chat';
import { devices as live, modules as running } from '../state/live';
import { menu } from '../state/menu';
import { demo, energyOn, may, session } from '../state/system';
import { showsEnergy } from '../home/model';
import { visitors } from './door';

/**
 * The stops, in the tour's order: each with its icon and, where the page
 * is an item of the menu or a section of Settings, that item's id, which
 * a person's presets may leave out.
 */
const STOPS = [
  ['home', 'home'],
  ['plan', 'plan', 'plan'],
  ['light', 'light'],
  ['energy', 'meter', 'energy'],
  ['calendar', 'calendar', 'calendar'],
  ['kids', 'star', 'calendar'],
  ['lists', 'checklist', 'lists'],
  ['chat', 'chat', 'chat'],
  ['rule', 'link', 'automation'],
  ['why', 'why', 'automation'],
  ['hunches', 'sparkles', 'automation'],
  ['homes', 'grid', 'homes'],
  ['grandma', 'heart'],
  ['panel', 'monitor'],
  ['networks', 'layers', 'plan'],
  ['assistant', 'wand', 'assistants'],
  ['undo', 'undo'],
] as const satisfies readonly (readonly [string, IconName, string?])[];
export type StopId = (typeof STOPS)[number][0];

/** A name of the story's as the answers have it: they come in the language shown (demo/words.ts). */
const said = (name: string) => demo.peek()?.said(name) ?? name;

const PEOPLE = ['Eva', 'Mia', 'Vera', 'Tom'];
/** Which of the story's people a name in the language shown is, as the tour's texts and `FIRST` call them; none for another's. */
export const whoIs = (name?: string) => PEOPLE.find((p) => said(p) === name)?.toLowerCase();

/** The stop worth seeing first as one of the story's people: a child's view, one's own flat. */
const FIRST: Record<string, StopId | undefined> = { mia: 'kids', vera: 'grandma' };

/** The stops that were found, in the order for the person looked as. */
export function inTurn(found: Found | null): { id: StopId; icon: IconName; to: Target }[] {
  const first = FIRST[whoIs(session.peek()?.person.name) ?? ''];
  return STOPS.flatMap(([id, icon]) => (found?.[id] ? [{ id, icon, to: found[id] }] : [])).sort((a, b) => Number(b.id === first) - Number(a.id === first));
}

/** Where a stop leads: a page of the household's first home, another home, or this browser as a wall panel. */
export interface Target {
  path: string;
  home?: { id: string; name: string };
  /** The wall panel to show, by the hub's id where it knows one. */
  panel?: { id?: string };
  /** How many there are, for a stop whose words count them. */
  count?: number;
}
export type Found = Partial<Record<StopId, Target>>;

/** The names the tour looks for: the story's own (its rules' ids, its lamp in the simulated module, the flat's name). */
const RULE = 'good_morning';
const WHY = 'hall_light_on';
const LAMP = 'living_ceiling';
const FLAT = "Grandma's flat";

const plain = (s: string) => s.replaceAll('’', "'").toLowerCase();
const at = (path: string): Target => ({ path });
const quiet = <T>(p: Promise<T>): Promise<T | undefined> => p.catch(() => undefined);

/** The floor whose plan shows most devices, and a network whose map its module keeps. */
async function plans(places: Place[] | undefined): Promise<{ floor?: string; items: Set<string> }> {
  const floors = (places ?? []).filter((p) => (p.type === 'floor' || p.type === 'home') && may('see', { place: p.id }));
  const all = await Promise.all(floors.map(async (p) => ({ id: p.id, items: (await quiet(api.plan(p.id)))?.items ?? [] })));
  const best = all.sort((a, b) => b.items.length - a.items.length)[0];
  return best?.items.length ? { floor: best.id, items: new Set(best.items.map((i) => i.device)) } : { items: new Set() };
}

/** Reads what the stops lead to, side by side (exported for the tests). */
export async function look(): Promise<Found> {
  const configure = may('configure');
  const [own, places, devices, modules, calendars, lists, chats, rules, hunches, homes, panels, changes] = await Promise.all([
    menu.peek() ?? quiet(request<Menu>('GET', '/menu')),
    quiet(api.places()),
    live.peek() ?? quiet(api.devices()),
    configure ? (running.peek() ?? quiet(api.modules())) : undefined,
    quiet(request<{ id: string }[]>('GET', '/calendars')),
    quiet(request<{ id: string; kind: string; hidden?: boolean; stars?: Record<string, number> }[]>('GET', '/lists')),
    chatShown.peek() ? quiet(request<{ id: string; kind: string }[]>('GET', '/chat/conversations')) : undefined,
    quiet(api.automation('rules')),
    configure ? quiet(api.hunches()) : undefined,
    (session.peek()?.homes ?? 1) > 1 ? quiet(api.homes()) : undefined,
    may('administer') ? quiet(request<{ id: string }[]>('GET', '/panels')) : undefined,
    configure ? quiet(api.changes({ limit: 1 })) : undefined,
  ]);
  const plan = await plans(places);
  const out: Found = { home: at('/') };
  if (plan.floor) out.plan = at(`/plan?floor=${encodeURIComponent(plan.floor)}`);
  // A demo that lets visitors try its devices offers whom to look as, too.
  const lamp = devices?.find((d) => d.module_device === LAMP && d.place);
  if (lamp && visitors.peek().length) out.light = at(`/room/${encodeURIComponent(lamp.place!)}`);
  if (energyOn.peek() && devices?.some(showsEnergy)) out.energy = at('/energy');
  if (calendars?.some((c) => !c.id.startsWith('holidays:'))) {
    out.calendar = at('/calendar');
    out.kids = at('/calendar?view=kids');
  }
  const shown = lists?.filter((l) => !l.hidden) ?? [];
  const stars = shown.find((l) => l.kind === 'chores' && l.stars) ?? shown.find((l) => l.kind === 'chores');
  if (shown.length) out.lists = at(stars ? `/lists/${encodeURIComponent(stars.id)}` : '/lists');
  const family = chats?.find((c) => c.kind === 'home') ?? chats?.[0];
  if (family) out.chat = at(`/chat/${encodeURIComponent(family.id)}`);
  const known = (id: string) => rules?.find((r) => r.document.id === id);
  const ran = (r: AutomationEntry | undefined) => (r?.state.last_run ? r : undefined);
  const drawn = known(RULE) ?? rules?.[0];
  if (drawn) out.rule = at(`/automation/rules/${encodeURIComponent(drawn.document.id)}#flow`);
  const told = ran(known(WHY)) ?? rules?.find((r) => ran(r));
  if (told) out.why = at(`/automation/rules/${encodeURIComponent(told.document.id)}/runs`);
  if (hunches?.on && hunches.hunches.length) out.hunches = at('/automation');
  if (homes && homes.homes.length > 1) out.homes = { ...at('/homes'), count: homes.homes.length };
  const flat = homes?.homes.find((h: HomeCard) => h.local && plain(h.name) === plain(said(FLAT)));
  if (flat) out.grandma = { path: '/', home: { id: flat.home ?? flat.id, name: flat.name } };
  if (panels) out.panel = { path: '/', panel: panels[0] ? { id: panels[0].id } : {} };
  const net = modules?.flatMap((m) => m.networks ?? []).find((n) => n.map && devices?.some((d: Device) => d.network === n.id && plan.items.has(d.id)));
  if (net) out.networks = at(`/plan?floor=${encodeURIComponent(plan.floor!)}&net=${encodeURIComponent(net.id)}`);
  else if (modules?.some((m) => m.networks?.length)) out.networks = at('/settings/networks');
  if (may('administer')) out.assistant = at('/settings/assistants');
  if (changes?.entries.length) out.undo = at('/settings/changes');
  // What the person's menu does not show is no page of theirs.
  const none = own?.not_shown;
  for (const [id, , page] of STOPS) if (page && (none?.menu.includes(page) || none?.settings.includes(page))) delete out[id];
  return out;
}

const KEY = 'homesm.demo.stops';
let reading: Promise<Found> | undefined;

/**
 * Where the stops lead for the person looked as: read once in the household's first home and kept for the
 * tab, since they lead there also from another home.
 */
export function findStops(): Promise<Found> {
  const who = session.peek()?.person.id ?? '';
  return (reading ??= (async () => {
    try {
      const v = JSON.parse(sessionStorage.getItem(KEY) ?? 'null') as { who: string; found: Found } | null;
      if (v?.who === who && here) return v.found;
    } catch {
      /* read again */
    }
    if (here) return { home: at('/') };
    const found = await look();
    try {
      sessionStorage.setItem(KEY, JSON.stringify({ who, found }));
    } catch {
      /* storage may be off: read again on the next page load */
    }
    return found;
  })());
}
