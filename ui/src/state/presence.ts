// Who is home: the household as the core lets this person see it, from the
// topic `presence` (the whole object each time), and setting one's own
// presence. The home screen's pill and chip read it; the sheet, the People
// page and a person's page read it too, beside the people's other details.
import { computed, signal } from '@preact/signals';
import { api } from '../api/client';
import type { Colour, Household, HouseholdPerson, Person, PersonChange } from '../api/types';
import { useEffect } from 'preact/hooks';
import { onTopic, useTopics } from './live';
import { isAdmin, loadPeople, may, people, session } from './system';

export const household = signal<Household | null>(null);

onTopic('presence', (m) => {
  if (m.data && typeof m.data === 'object') household.value = m.data as Household;
});

/** Receives who is home while the component is shown. */
export const usePresence = () => useTopics('presence');

/** Reads the household once over HTTP, when the event connection has not brought it. */
export async function loadHousehold() {
  if (household.peek()) return;
  try {
    household.value = await api.household();
  } catch {
    /* shown when the topic brings it */
  }
}

/** One person as the household shows them, when the asker may see them. */
export const inHousehold = (id: string): HouseholdPerson | undefined => household.value?.people.find((p) => p.id === id);

/** The signed-in person in the household; undefined while not known or when their tracking is off. */
export const me = computed(() => {
  const id = session.value?.person.id;
  return id ? household.value?.people.find((p) => p.id === id) : undefined;
});

/** Whether the household's summary is shown to this person: not to a visitor. */
export const seesHousehold = computed(() => !!household.value?.occupancy);

/** Whether the asker may see a person's page: their own, or any for an administrator. */
export const mayOpen = (id: string) => may('administer') || session.value?.person.id === id;

/** Whether the asker may mark a person home, away, asleep or awake. */
export const maySet = (id: string) => may('administer') || session.value?.person.id === id;

const ASKED = 'homesm.asked_home';
/** Whether "Are you home?" was asked in this session, or need not be: the person said themselves that they are away. */
export const askedHome = signal(((): boolean => {
  try {
    return sessionStorage.getItem(ASKED) === '1';
  } catch {
    return false;
  }
})());
export function setAskedHome() {
  askedHome.value = true;
  try {
    sessionStorage.setItem(ASKED, '1');
  } catch {
    /* asked again only in this tab */
  }
}

/** Sets a person's presence, shown at once and put back when the core refuses. */
export async function setPresence(id: string, change: Pick<PersonChange, 'home' | 'asleep'>) {
  if (id === session.peek()?.person.id && change.home === false) setAskedHome();
  const before = household.peek();
  if (before) {
    const now = new Date().toISOString();
    household.value = {
      ...before,
      people: before.people.map((p) => {
        if (p.id !== id) return p;
        const pr = p.presence ?? { state: 'unknown' as const };
        if (change.asleep === true) return { ...p, presence: { ...pr, state: 'home' as const, asleep: true, asleep_since: now, since: pr.state === 'home' ? pr.since : now } };
        if (change.asleep === false) return { ...p, presence: { ...pr, asleep: false, asleep_since: undefined } };
        if (change.home !== undefined) return { ...p, presence: { ...pr, state: change.home ? ('home' as const) : ('away' as const), since: now, asleep: change.home ? pr.asleep : false } };
        return p;
      }),
    };
  }
  try {
    const p = await api.patchPerson(id, change);
    const list = people.peek();
    if (list) people.value = list.map((x) => (x.id === id ? { ...x, ...p } : x));
  } catch (e) {
    household.value = before;
    throw e;
  }
}

export const COLOURS: Colour[] = ['green', 'teal', 'blue', 'indigo', 'violet', 'pink', 'red', 'orange', 'amber', 'olive', 'brown', 'slate'];

/** A letter with the marks written on it ("e" and its accent, a letter of any script). */
const LETTER = /\p{L}\p{M}*/u;

/** The initials of a name: the first letter of its first and last word that hold a letter; signs, digits and emoji make none ("Nina (babysitter)" is "NB"). */
export function initials(name: string): string {
  const words = name.split(/\s+/).flatMap((w) => LETTER.exec(w)?.[0] ?? []);
  const out = words.length > 1 ? words[0]! + words.at(-1)! : (words[0] ?? '');
  return out.toLocaleUpperCase() || '?';
}

/** A person's colour: theirs, or one chosen from the id as the core does when none was set. */
export function colourOf(p: Pick<Person, 'id'> & { colour?: Colour }): Colour {
  if (p.colour) return p.colour;
  let h = 0;
  for (const c of p.id) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return COLOURS[h % COLOURS.length]!;
}

/** Whether a person uses HomeSM now (Person.active), when the asker may know it:
 * themselves, or anyone for an administrator. A person without a sign-in has none. */
export function activeOf(id: string): Person['active'] | undefined {
  const p = people.value?.find((x) => x.id === id);
  return p && p.sign_in !== false ? p.active : undefined;
}

/** Reads the people again each minute while the page is shown, so that the
 * dots on their pictures follow who uses HomeSM now: the core says it only
 * when asked. For administrators; anyone else sees only themselves. */
export function useActiveFollowed() {
  const admin = isAdmin.value;
  useEffect(() => {
    if (!admin) return;
    const again = () => document.visibilityState === 'visible' && void loadPeople(true);
    void loadPeople();
    const timer = window.setInterval(again, 60_000);
    document.addEventListener('visibilitychange', again);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', again);
    };
  }, [admin]);
}

/** The address of a person's own picture, when they have one (Person.picture): from the people, else the household, else, for the signed-in person, the session, else by the version `given` with the person (chat's, for someone the asker may not see elsewhere). */
export function pictureOf(id: string, given?: string): string | undefined {
  const one = (list?: { id: string }[] | null) => (list?.find((p) => p.id === id) as { picture?: string } | undefined)?.picture;
  const v = one(people.value) ?? one(household.value?.people) ?? one(session.value && [session.value.person]) ?? given;
  return v ? api.pictureUrl(id, v) : undefined;
}
