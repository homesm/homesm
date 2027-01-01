// The person's menu (A46): for every screen and for each kind of screen they
// gave a menu of its own, the main menu items they hide and their order;
// whether the menu starts folded to the side; the presets administrators
// gave them or their groups; from `GET /menu` and the topic `menu`. The kind
// of this screen is the browser's width, followed as it changes: a phone
// below 600 px, a tablet below 1,024 px, a computer from there (the sizes the
// calendar's default view uses). What administrators leave out of the menu
// and Settings is the core's answer (`not_shown`, `left_out`); the person's
// own choice only hides more and orders. A hidden page's address still
// opens it; nothing here decides what anyone may do.
import { computed, signal } from '@preact/signals';
import { api } from '../api/client';
import type { Menu, MenuChoice } from '../api/types';
import type { IconName } from '../kit/icons';
import { onTopic } from './live';
import { demo, session } from './system';

export const menu = signal<Menu | null>(null);

onTopic('menu', (m) => {
  if (m.data && typeof m.data === 'object' && !Array.isArray(m.data)) heard(m.data as Menu);
  // Carried again when what the person may use may have changed, whether they have chat among it: the session says it.
  if (m.type === 'changed') api.session().then((s) => (session.value = s), () => 0);
});

/** Reads the menu, when signed in (`asked`: it was asked for as the page opened); without one the menu shows everything. */
export async function loadMenu(asked = api.menu()) {
  try {
    heard(await asked);
  } catch {
    heard(null);
  }
}

/** A kind of screen, as `Menu.screens` names it. */
export type ScreenKind = 'desktop' | 'tablet' | 'phone';
const phone = matchMedia('(max-width: 599px)');
const tablet = matchMedia('(max-width: 1023px)');
const kindNow = (): ScreenKind => (phone.matches ? 'phone' : tablet.matches ? 'tablet' : 'desktop');
/** The kind of this screen, by the browser's width as it changes (a tablet turned, a window made wider). */
export const screenKind = signal(kindNow());
for (const q of [phone, tablet]) q.addEventListener('change', () => (screenKind.value = kindNow()));

/** The menu a kind of screen shows: its own when the person gave it one, else the menu of every screen. */
export const menuOf = (kind: ScreenKind) => menu.value?.screens?.[kind] ?? menu.value;

/**
 * Main menu ids in a menu's order: those it names first, as it names them;
 * one it does not name right after the item before it in the standard order
 * (first when it is first there); an id the standard order does not know is
 * passed over. No order, or an empty one, is the standard order.
 */
export function inOrder(standard: string[], order?: string[]): string[] {
  const out = [...new Set(order)].filter((x) => standard.includes(x));
  standard.forEach((x, i) => out.includes(x) || out.splice(i && out.indexOf(standard[i - 1]!) + 1, 0, x));
  return out;
}

/** Whether this screen's main menu leaves out an item: administrators leave it out, or the person hides it here. */
export const menuHides = (id: string) => !!menu.value && (menu.value.not_shown.menu.includes(id) || !!menuOf(screenKind.value)?.hidden.includes(id));

/** Whether Settings leaves out a section from its list. */
export const settingsHides = (id: string) => menu.value?.not_shown.settings.includes(id) ?? false;

/** Whether a preset leaves out a tool of the home screen: its Edit, or "More options" in the editor's bar. */
export const homeScreenHides = (id: 'edit' | 'more_options') => menu.value?.not_shown.home_screen?.includes(id) ?? false;

/**
 * A menu with one of the person's own choices applied as the core applies
 * it: each field given replaces its own; a kind of screen given keeps what
 * it leaves out as the kind's own menu has it or, for a kind without one,
 * as the menu of every screen has it after the choice; a kind set to `null`
 * shows the menu of every screen again.
 */
export function withChoice(m: Menu, c: MenuChoice): Menu {
  const { screens, ...rest } = c;
  const out: Menu = { ...m, ...rest, screens: { ...m.screens } };
  for (const [k, v] of Object.entries(screens ?? {})) {
    const kind = k as ScreenKind;
    const was = out.screens[kind] ?? out;
    if (v === null) delete out.screens[kind];
    else if (v) out.screens[kind] = { hidden: v.hidden ?? was.hidden, order: v.order ?? was.order };
  }
  return out;
}

// The person's own choices on their way, in the order they were sent, and,
// while any is, the core's latest word on the menu: a topic, a read, or the
// answer to the latest choice answered so far (one answered after a later
// one is passed over). The menu shown is that word with every choice still
// on its way applied over it, so that the topic or the answer of one choice
// does not take back the next (a row moved again and again), and a refused
// choice leaves the screen alone, the others staying shown.
const onWay: MenuChoice[] = [];
let word: Menu | null = null;
let sent = 0;
let answered = 0;
const show = () => (menu.value = word && onWay.reduce(withChoice, word));

/** What the core says the menu is: shown at once, or with the choices still on their way over it; in a demo with what the visitor chose in this tab. */
function heard(said: Menu | null) {
  const m = (said && demo.peek()?.withMenu(said)) ?? said;
  word = m;
  if (onWay.length) show();
  else menu.value = m;
}

/**
 * Saves the person's own choice: only what it changes, every field left out
 * staying as it is. Shown at once; taken back if the core refuses it.
 */
export async function setOwnMenu(next: MenuChoice) {
  if (!onWay.length) word = menu.peek();
  const mine = ++sent;
  onWay.push(next);
  show();
  try {
    const m = await api.putMenu(next);
    if (mine > answered) {
      answered = mine;
      word = m;
    }
  } finally {
    onWay.splice(onWay.indexOf(next), 1);
    show();
  }
}

/**
 * The main menu's items as the shell lists them, in the standard order (app.tsx), for Settings › Menu:
 * `shown` whether this person may use it here; `here` whether this home can have it, by the home
 * alone, never anyone's session or rights: Chat only while chat is on in the home, Building only in a
 * building, every other item always (Homes, as Multihome is each person's own switch; Notifications,
 * as anyone without chat keeps it while chat is on).
 */
export type MenuItem = { id: string; icon: IconName; label: () => string; shown: () => boolean; here: () => boolean };
export const menuItems = signal<MenuItem[]>([]);

// Two choices of how the UI meets the person, kept with their menu so that
// they follow them to every browser: whether the home screen's editor
// offers more options, and whether technical details show. Neither changes
// what a screen shows to anyone or what anyone may do.

/** Whether the home screen's editor offers more options ("More options" in its bar), unless a preset hides the switch. */
export const moreOptions = computed(() => (menu.value?.more_options ?? false) && !homeScreenHides('more_options'));
/** Whether technical details show: ids, module messages, the evidence of each command, a rule opening at the advanced level. */
export const technical = computed(() => menu.value?.technical ?? false);

/** Saves one of the two choices, and nothing else of the menu. */
export async function setChoice(next: { more_options?: boolean; technical?: boolean }) {
  if (menu.peek()) await setOwnMenu(next);
}
