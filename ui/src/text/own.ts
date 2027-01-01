// What someone chose of how things are shown to them (Settings › Language
// and region; docs/development/ui.md, "The person's own way"), as this
// browser keeps it, so that the first paint is theirs. For a person who is
// signed in it is a copy of what the core keeps (state/region.ts), with
// whose it is; it holds until the core's word arrives. In a browser nobody
// is signed in on (the sign-in page, a demo) it is this browser's own: the
// language under `homesm.lang`, where a demo's door reads it too, and the
// rest here. That language stays beneath a person who has none of their own:
// it says nothing about whose it was. Only one picked on the sign-in or
// first-run page in this visit is for the person who comes in
// (`homesm.picked`, kept over a page loaded again).
import { signal } from '@preact/signals';
import type { Region } from '../api/types';

const COPY = 'homesm.region';
const LANG = 'homesm.lang';
/** That the language was picked in this visit: '' for whoever comes in, or the one person it could not be saved for yet. */
const PICKED = 'homesm.picked';

function read(): { of?: string; region: Region } {
  try {
    const v = JSON.parse(localStorage.getItem(COPY) ?? 'null') as { of?: unknown; region?: unknown } | null;
    if (v && v.region && typeof v.region === 'object') return { ...(typeof v.of === 'string' ? { of: v.of } : {}), region: v.region as Region };
  } catch {
    /* storage may be off, or hold something else */
  }
  return { region: {} };
}

/** The language kept for this browser, whoever chose it; none after it became someone's own. */
function browserChoice(): string | undefined {
  try {
    return localStorage.getItem(LANG) ?? undefined;
  } catch {
    return undefined;
  }
}

/** The language kept for this browser, beneath a person who chose none. */
export const beneath = () => (read().of ? browserChoice() : undefined);

/** The language picked on the sign-in or first-run page in this visit, for this person. */
export function pickedFor(person: string): string | undefined {
  try {
    const of = sessionStorage.getItem(PICKED);
    return of === '' || of === person ? browserChoice() : undefined;
  } catch {
    return undefined;
  }
}

/** The person has a language of their own now; or, with `waits`, the one picked is still to be saved for them alone. */
export function settlePicked(waits?: string) {
  try {
    if (waits) return sessionStorage.setItem(PICKED, waits);
    sessionStorage.removeItem(PICKED);
    localStorage.removeItem(LANG);
  } catch {
    /* storage may be off: nothing was kept */
  }
}

/** What this browser keeps, as a page that is loaded again opens with it. */
export function keptOwn(): Region {
  const kept = read();
  const language = kept.of ? kept.region.language : browserChoice();
  const { language: _, ...rest } = kept.region;
  return language ? { ...rest, language } : rest;
}

/** What was chosen, by the person shown here or in this browser; a field nobody chose is left out. */
export const own = signal<Region>(keptOwn());

/** Shows things so from now on and keeps it: a copy of `of`'s own, over the language of this browser, or without `of` this browser's own choice. */
export function keepOwn(region: Region, of?: string) {
  own.value = region;
  const { language, ...rest } = region;
  try {
    if (language && !of) localStorage.setItem(LANG, language);
    else if (!of) localStorage.removeItem(LANG);
    const kept = of ? { of, region } : { region: rest };
    if (Object.keys(kept.region).length || of) localStorage.setItem(COPY, JSON.stringify(kept));
    else localStorage.removeItem(COPY);
  } catch {
    /* storage may be off: it lasts while the page is open */
  }
}

/** A language picked on a page nobody is signed in on: this browser's own from now on, whoever's copy it held, and the person's who comes in. */
export function keepLanguage(language: string) {
  keepOwn({ ...own.peek(), language });
  try {
    sessionStorage.setItem(PICKED, '');
  } catch {
    /* storage may be off */
  }
}
