// What a press in the Calendar tab's row, or in its panel "What to show",
// makes of what shows. A person's switch hides or shows that person's events
// and changes nobody else's; a calendar's switch that calendar alone, and
// with everything switched off nothing shows. Loaded when the row is first
// pointed at. What a selection means (whose events stand where, which
// calendars show, who is on) is store.ts.
import type { Calendar } from './api';
import { type Selection, activeOf, namedOf, personOn, soleOf, whose } from './store';

/** A person's calendars: those for them, and theirs that are for nobody else. */
const ofPerson = (all: Calendar[], person: string) => all.filter((c) => whose(c).includes(person));

/** A person switched on or off; `who`, the others in the row, stay as they are. */
export function withPerson(s: Selection, p: string, on: boolean, all: Calendar[], who: string[]): Selection {
  const without = (s.without ?? []).filter((x) => x !== p);
  let next: Selection = { ...s, without: on ? without : [...without, p] };
  // Nothing that shows may hold their events: their calendars show, and their events wherever they stand.
  if (on && !personOn(next, p, all)) next = { ...next, nothing: false, people: [...s.people.filter((x) => x !== p), p] };
  for (const q of who) {
    const was = personOn(s, q, all);
    if (q === p || was === personOn(next, q, all)) continue;
    // One who showed by a calendar that is this person's too keeps that calendar; one who did not is hidden where theirs now show.
    if (was) next = { ...next, calendars: [...next.calendars, ...namedOf(s, all).filter((c) => whose(c).includes(q)).map((c) => c.id)] };
    else next = { ...next, without: [...next.without!, q] };
  }
  return next;
}

/** A calendar switched on or off. */
export function withCalendar(s: Selection, c: Calendar, on: boolean, all: Calendar[]): Selection {
  let without = s.without ?? [];
  const now = new Set(namedOf(s, all).map((x) => x.id));
  const owner = soleOf(c);
  if (on && owner && without.includes(owner)) {
    // Its person was hidden: they show again with this calendar, not with their others, which stood switched off beside it.
    without = without.filter((x) => x !== owner);
    for (const x of ofPerson(all, owner)) if (soleOf(x)) now.delete(x.id);
  }
  on ? now.add(c.id) : now.delete(c.id);
  // A selection of every calendar names none, so that calendars added later show too.
  if (now.size === all.length) return { calendars: [], people: [], without };
  const people = s.people.filter((p) => without.includes(p) || ofPerson(all, p).every((x) => now.has(x.id)));
  return { calendars: all.filter((x) => now.has(x.id)).map((x) => x.id), people, without, nothing: !now.size && !activeOf({ calendars: [], people, without }).length };
}
