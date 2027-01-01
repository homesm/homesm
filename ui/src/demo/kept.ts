// What a visitor of a demo arranges for themselves (docs/development/ui.md, "A demo"): the calendar's
// view, the menu, their home screen, the temperature's unit, how far they read a conversation. The demo
// keeps nothing a visitor sends, so it stays in this browser tab, apart for each home and gone with the
// tab, or when the visitor looks as another person. Used in a demo alone; the names are the home's and
// the thing's, never what someone wrote to anyone.
import { signal } from '@preact/signals';
import { here } from '../api/client';

const KEY = 'homesm.demo.kept';

function read(): Record<string, unknown> {
  try {
    const v: unknown = JSON.parse(sessionStorage.getItem(KEY) ?? '{}');
    return v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : {};
  } catch {
    return {};
  }
}

const all = signal(read());
const name = (what: string) => `${here?.id ?? 'home'}/${what}`;

/** What is kept of `what` in the home this page shows; what reads it while it draws is drawn again when it changes. */
export const kept = <T>(what: string) => all.value[name(what)] as T | undefined;

/** Keeps `value`, for this tab. */
export function keep(what: string, value: unknown) {
  all.value = { ...all.peek(), [name(what)]: value };
  try {
    sessionStorage.setItem(KEY, JSON.stringify(all.peek()));
  } catch {
    /* storage may be off or full: it lasts while the page is open */
  }
}

/** Forgets everything kept: the visitor looks as another person. */
export function forgetKept() {
  all.value = {};
  try {
    sessionStorage.removeItem(KEY);
  } catch {
    /* as above */
  }
}
