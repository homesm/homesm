// A phone's bar at the bottom: at most five places. While the menu shows
// five items or fewer, all of them are on it. With more, it keeps four and
// adds More, a sheet with every other item the menu shows, in the menu's
// order, so that no item is out of reach. Which four: when the person has
// an order of their own for this screen (the kind's own, or every screen's
// while the kind has none), the first four in it; with none, four by the
// person's rights, drawn in the menu's order: for one who may not configure
// the home, Home, Lists, Calendar and Notifications; for one who may, Home,
// Lists, Notifications and Automation. Chat, where it is on for the person,
// stands in Notifications' place in either (their menu then has no
// Notifications). What their menu leaves out is not there, and the next
// items take its place.

/** The places a phone's bar holds; with more items, the first ones and More. */
export const BAR = 5;

/** The items a phone's bar keeps first when they do not all fit, by the person's rights. */
export const phoneFirst = (configure: boolean): string[] => (configure ? ['home', 'lists', 'notifications', 'chat', 'automation'] : ['home', 'lists', 'calendar', 'notifications', 'chat']);

/**
 * A phone's bar from the items the menu shows, in its order: all of them
 * while they fit, else four (the first four with an order of the person's,
 * `own`, else phoneFirst's first) and More with every other one.
 */
export function phoneBar<T extends { id: string }>(items: T[], configure: boolean, own?: boolean): { bar: T[]; more: T[] } {
  if (items.length <= BAR) return { bar: items, more: [] };
  const first = own ? [] : phoneFirst(configure);
  const rank = (n: T) => {
    const i = first.indexOf(n.id);
    return i < 0 ? first.length : i;
  };
  const kept = new Set([...items].sort((a, b) => rank(a) - rank(b)).slice(0, BAR - 1));
  return { bar: items.filter((n) => kept.has(n)), more: items.filter((n) => !kept.has(n)) };
}
