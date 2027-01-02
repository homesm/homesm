// The groups of people of the home, from the topic `groups` (the whole list
// each time), as the core lets this person see them: every group for an
// administrator, else those they are in, directly or through one inside. A
// group's name in the viewer's language (a ready-made group keeps one of
// ours until it is renamed), its rights in a few words, which groups a
// person is in, and where each group sits among the others (the groups
// around it, the groups inside it). The people's pages read it. A read that
// failed while no list had come is kept with why (`groupsUnread`): the list
// then stands as none for the pages that only name groups, and a page that
// needs to know them says it.
import { batch, signal } from '@preact/signals';
import { api } from '../api/client';
import type { Group, Person, Rights } from '../api/types';
import { onTopic, useTopics } from '../state/live';
import { loadPeople, people } from '../state/system';
import { t } from '../text/t';

export const groups = signal<Group[] | null>(null);
/** Why the groups could not be read, while no list has come since; null else. */
export const groupsUnread = signal<unknown>(null);

onTopic('groups', (m) => {
  if (!Array.isArray(m.data)) return;
  batch(() => {
    groups.value = m.data as Group[];
    groupsUnread.value = null;
  });
  // Who is in which group, and what each may do with theirs, changed: the people again.
  if (m.type === 'changed' && people.peek()) void loadPeople(true);
});

/** Receives the groups while the component is shown. */
export const useGroups = () => useTopics('groups');

/**
 * Reads the groups over HTTP, when the event connection has not brought
 * them or they could not be read before. A read that fails leaves a list
 * that came before as it was; with none, they stand as none, with why.
 */
export async function loadGroups(force = false) {
  if (groups.peek() && !groupsUnread.peek() && !force) return;
  try {
    const list = await api.groups();
    batch(() => {
      groups.value = list;
      groupsUnread.value = null;
    });
  } catch (e) {
    if (groups.peek() && !groupsUnread.peek()) return;
    batch(() => {
      groups.value = groups.peek() ?? [];
      groupsUnread.value = e;
    });
  }
}

export const groupById = (id: string | undefined) => (id ? groups.value?.find((g) => g.id === id) : undefined);

/** The groups a person is in directly, as far as the asker knows, in the home's order. */
export function groupsOfPerson(p: Pick<Person, 'id' | 'groups'>): Group[] {
  const list = groups.value ?? [];
  const ids = new Set(p.groups ?? list.filter((g) => g.people?.includes(p.id)).map((g) => g.id));
  return list.filter((g) => ids.has(g.id));
}

// Groups inside groups: a group sits inside one other at most (`parent`),
// four levels deep at most; its people are in every group around it too.

/** Levels of groups inside groups at most, as the core holds them. */
export const MAX_LEVELS = 4;

/** The groups right inside a group (none: those at the top), in the home's order. */
export const childrenOf = (id: string | undefined, list: Group[] = groups.value ?? []) => list.filter((g) => (g.parent ?? undefined) === id);

/** A group and the groups around it, the outermost first. */
export function chainOf(id: string, list: Group[] = groups.value ?? []): Group[] {
  const out: Group[] = [];
  for (let g = list.find((x) => x.id === id); g && out.length < MAX_LEVELS && !out.includes(g); g = g.parent ? list.find((x) => x.id === g!.parent) : undefined) out.unshift(g);
  return out;
}

/** The level a group is on, from 0 at the top. */
export const depthOf = (id: string, list?: Group[]) => Math.max(0, chainOf(id, list).length - 1);

/** Every group inside a group, at any depth. */
export function insideOf(id: string, list: Group[] = groups.value ?? []): Group[] {
  return list.filter((g) => g.id !== id && chainOf(g.id, list).some((x) => x.id === id));
}

/** The levels a group and the groups inside it take: 1 with none inside. */
export const heightOf = (id: string, list?: Group[]) => 1 + Math.max(0, ...insideOf(id, list).map((g) => depthOf(g.id, list) - depthOf(id, list)));

/** The groups a person is in through another, each with the group of theirs that brings them in. */
export function throughOf(direct: Group[], list: Group[] = groups.value ?? []): Map<string, Group> {
  const via = new Map<string, Group>();
  for (const d of direct) for (const g of chainOf(d.id, list).slice(0, -1)) if (!direct.some((x) => x.id === g.id) && !via.has(g.id)) via.set(g.id, d);
  return via;
}

/** Everyone in a group: there themselves, or through a group inside it (with that group). */
export function peopleIn(g: Group, list: Group[] = groups.value ?? []): { direct: string[]; through: { id: string; via: Group }[] } {
  const direct = g.people ?? [];
  const through: { id: string; via: Group }[] = [];
  for (const x of insideOf(g.id, list)) for (const p of x.people ?? []) if (!direct.includes(p) && !through.some((y) => y.id === p)) through.push({ id: p, via: x });
  return { direct, through };
}

/** Their names, as a line: "Hosts, Garage". */
export const groupNames = (list: Group[]) => list.map(groupName).join(', ');

/** How someone in these groups counts: living here when any of them says so. */
export const roleOfGroups = (list: Group[]) => (list.some((g) => g.role === 'resident') ? 'resident' : list[0]?.role);

/** A group's name: its own, or a ready-made group's in the viewer's language. */
export function groupName(g: Group | undefined): string {
  if (!g) return '';
  return g.name ?? (g.preset ? t(`groups.preset_${g.preset}`) : g.id);
}

/** What a group inside another adds, in a few words: "adds 1 room · no locks"; "adds nothing new" when it gives nothing and limits nothing. */
export function addsText(r: Rights): string {
  const none = r.home === 'none' && !Object.keys(r.places ?? {}).length && !Object.keys(r.devices ?? {}).length;
  const limits = [r.valid?.weekly?.length ? t('groups.sum_hours') : null, r.home_network_only ? t('access.home_only_short') : null].filter(Boolean);
  if (none && !limits.length) return t('groups.adds_nothing');
  return [none ? t('groups.adds_no_rights') : t('groups.adds', { rights: rightsOnly(r) }), ...limits].join(' · ');
}

/** What rights give, without their hours and the home network only: "1 room · no locks". */
export const rightsOnly = (r: Rights) => rightsSummary({ ...r, valid: undefined, home_network_only: false });

/** What rights allow, in a few words: "Use · no locks", "2 rooms · no locks · home network only". */
export function rightsSummary(r: Rights): string {
  const rooms = Object.keys(r.places ?? {}).length;
  const devices = Object.keys(r.devices ?? {}).length;
  const parts: string[] = r.home !== 'none' || (!rooms && !devices) ? [t(`right.${r.home}`)] : [];
  if (rooms) parts.push(t('groups.sum_rooms', { count: rooms }));
  if (devices) parts.push(t('groups.sum_devices', { count: devices }));
  if (r.home !== 'none' || rooms || devices) parts.push(r.protected_kinds ? t('groups.sum_protected') : t('groups.sum_no_protected'));
  if (r.valid?.weekly?.length) parts.push(t('groups.sum_hours'));
  if (r.home_network_only) parts.push(t('access.home_only_short'));
  return parts.join(' · ');
}
