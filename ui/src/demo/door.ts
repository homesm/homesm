// A demo in the page (`System.demo`; docs/contracts/api.md, "A demo"; docs/development/ui.md, "A demo").
// Whoever only looks changes nothing and is told of no refusal; a demo's door (`door`) stands before
// every request (`useDoor` in api/client.ts; demo/start.tsx puts it there):
//
// - what the page sends by itself while someone looks ("the tab is touched", this browser's place) is not
//   sent (`LEFT_OUT`);
// - what a visitor arranges for themselves (the calendar's view, their menu, their home screen, the
//   temperature's unit), and how far they read a conversation, is kept in this browser tab (demo/kept.ts);
// - a command, a scene's run and the rule editor's checks go to the core, which lets some of them pass;
// - every other change is refused at once, as the core would refuse it, with no wait and nothing sent.
//
// A visitor looks as one of the people the core offers (`demo_visitors`): a cookie names the person, and
// the core answers everything as theirs.
import { computed } from '@preact/signals';
import { notInDemo, type Door } from '../api/client';
import type { components } from '../api/schema';
import type { Menu, MenuChoice, Screen, System, SystemSettings } from '../api/types';
import { menu, withChoice } from '../state/menu';
import { session, system } from '../state/system';
import { forgetKept, keep, kept } from './kept';
import { fahrenheitIn } from './place';
import { beside, setTour, tour } from './seen';

/** Someone a visitor may look as: the person, and their name. */
export type Visitor = NonNullable<System['demo_visitors']>[number];
/** Whom a visitor may look as, whom they come as first; none in a demo that offers no choice. */
export const visitors = computed(() => system.value?.demo_visitors ?? []);

/**
 * Looks as `person` from now on, on the home screen or the page `to`: the core reads the cookie with every request.
 * On the home screen the tour says what is different, in its panel where that stands beside the page, else in a
 * small card; the way back to the first person needs none, and a page of its own shows it itself.
 */
export function seeAs(person: string, to = '/') {
  document.cookie = `homesm_demo_as=${encodeURIComponent(person)}; path=/; SameSite=Lax`;
  forgetKept();
  const first = person === visitors.peek()[0]?.person;
  setTour({ view: tour.peek().view === 'stops' && beside() ? 'stops' : first || to !== '/' ? 'closed' : 'as', at: undefined });
  // Not every person may open the home shown now: the household's first home, where all of them are at home or come to.
  try {
    sessionStorage.removeItem('homesm.home');
  } catch {
    /* storage may be off */
  }
  location.assign(to);
}

const ID = '[^/?]+';
const any = (...paths: string[]) => new RegExp(`^(?:${paths.map((p) => p.replaceAll('*', ID)).join('|')})$`);
/** What the core answers itself, though it is no read: commands, which it judges one by one, a scene's run, and the checks of the rule editor, which keep nothing. */
const ASKED = any('/devices/*/command', '/places/*/command', '/automation/scenes/*/run', '/automation/check', '/automation/moments', '/automation/replay');
/** What the page sends by itself while someone looks. */
const LEFT_OUT = any('/calendar/watch', '/people/*/location');
/** How far a conversation was read. */
const READ = /^\/chat\/conversations\/([^/]+)\/read$/;

/** The person's own layer of the home screen, as `/people/{id}/screen` answers it. */
interface OwnScreen {
  screen: Screen;
  own: boolean;
}

/** Whether two values are the same, whatever the order of their fields. */
const same = (a: unknown, b: unknown): boolean =>
  a === b || (!!a && !!b && typeof a === 'object' && typeof b === 'object' && [...new Set([...Object.keys(a), ...Object.keys(b)])].every((k) => same(a[k as never], b[k as never])));

/** `System` with the temperature's unit the visitor chose here, else °F where it is read (demo/place.ts). */
export const withUnits = (s: System): System => {
  if (!s.demo) return s;
  const units = kept<System['units']>('units') ?? (fahrenheitIn() ? { ...s.units, temperature: 'fahrenheit' as const } : undefined);
  return units ? { ...s, units } : s;
};

/** The menu with what the visitor chose in this tab. */
export const withMenu = (m: Menu): Menu => ({ ...m, ...kept<Partial<Menu>>('menu') });

/** How far the visitor read each conversation in this tab, by its id. */
const read = () => kept<Record<string, number>>('chat_read') ?? {};
/** A conversation in the overview: one read in this tab has nothing unread. */
export const readHere = (s: components['schemas']['ChatSummary']) => (read()[s.id] === undefined ? s : { ...s, unread: 0, mentions: 0 });
/** What the menu counts, without the conversations read in this tab. */
export function leftToRead(c: components['schemas']['ChatCount'] | undefined) {
  const unread = (c?.unread ?? 0) - Object.keys(read()).length;
  return c && { ...c, unread: Math.max(0, unread), mentions: unread > 0 ? c.mentions : 0 };
}

/** A demo's door: what a request is answered with, by the page or by the core (`ask`). */
export const door: Door = async (method, path, body, ask) => {
  const mine = `/people/${encodeURIComponent(session.peek()?.person.id ?? '')}/screen`;
  if (method === 'GET') {
    if (path === '/calendar/view') return kept('calendar') ?? ask(body);
    // No weather service is asked: the page and the card say why there is no radar.
    if (path === '/maps/radar') return { none: 'demo' };
    if (path === mine) return { ...((await ask(body)) as object), ...kept<OwnScreen>('screen') };
    return ask(body);
  }
  if (ASKED.test(path)) return ask(body);
  const seen = READ.exec(path);
  if (seen) return keep('chat_read', { ...read(), [seen[1]!]: (body as { seq: number }).seq });
  if (LEFT_OUT.test(path)) return undefined;
  if (path === '/calendar/view') {
    keep('calendar', body);
    return body;
  }
  const now = menu.peek();
  if (path === '/menu' && now) {
    const m = withChoice(now, body as MenuChoice);
    keep('menu', { hidden: m.hidden, order: m.order, folded: m.folded, technical: m.technical, more_options: m.more_options, screens: m.screens });
    return m;
  }
  if (path === mine) {
    const screen = (method === 'DELETE' ? { format: 2 } : body) as Screen;
    keep('screen', { screen, own: method !== 'DELETE' } satisfies OwnScreen);
    return screen;
  }
  const s = system.peek();
  if (path === '/system' && s) {
    // The form sends every setting: the unit is the visitor's, any other that differs is the home's.
    const { units, ...rest } = body as SystemSettings;
    if (Object.entries(rest).every(([k, v]) => same(v, s[k as keyof System]))) {
      keep('units', units);
      return withUnits(s);
    }
  }
  throw notInDemo();
};
