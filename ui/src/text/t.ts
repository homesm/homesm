// The one translation function. English (en.ts) is the source of every text
// and of the typed keys: a key that is not in en.ts fails the type check and
// the build. Every other language is one JSON file in ./locales; adding a
// language is adding a file (and passing scripts/check-locale.mjs). Plural
// forms follow Intl.PluralRules.
//
// The build splits every language by where its texts are used
// (scripts/texts.ts): the first load's texts are read before the first paint,
// and a part loaded later (a page, a sheet, the rule editor) reads its own
// texts in the language shown beside its code, its import resolving once both
// are in (withTexts()), so t() answers at once and never shows a key. A text a
// language lacks is English's.
import { batch, signal } from '@preact/signals';
import { base, languages as codes, main } from 'virtual:homesm-texts';
import type en from './en';
import { beneath, keepLanguage, keptOwn } from './own';

export interface Plural {
  zero?: string;
  one?: string;
  two?: string;
  few?: string;
  many?: string;
  other: string;
}
export type Msg = string | Plural;
export type Key = keyof typeof en;
type Dict = Partial<Record<Key, Msg>>;

/** Language codes with a translation, English first. */
export const languages: string[] = codes;

/** The UI language. */
export const lang = signal('en');
const current = signal<Dict>({});
let plural = new Intl.PluralRules('en');

/** The parts shown (their file names): the first load's, and each one read since. */
const parts = new Set([main]);
/** The parts in the texts shown, in the UI language. */
let merged = new Set<string>();
/** Texts read so far, by language and part; a failed read is tried again when next asked for. */
const read = new Map<string, Promise<Dict>>();
/** Counts language changes, so that only the last one asked for is applied. */
let changes = 0;

function texts(code: string, part: string): Promise<Dict> {
  const url = `${base}${code}/${part}.json`;
  let p = read.get(url);
  if (!p) {
    p = fetch(url).then((r) => {
      if (!r.ok) throw new Error(`${url}: ${r.status}`);
      return r.json() as Promise<Dict>;
    });
    p.catch(() => read.delete(url));
    read.set(url, p);
  }
  return p;
}

/** Reads a part's texts in the UI language and shows them with the rest. */
async function need(part: string): Promise<void> {
  parts.add(part);
  for (;;) {
    if (merged.has(part)) return;
    const code = lang.peek();
    const dict = await texts(code, part);
    // A language change that finished meanwhile read this part too.
    if (lang.peek() !== code) continue;
    if (!merged.has(part)) {
      current.value = { ...current.peek(), ...dict };
      merged.add(part);
    }
    return;
  }
}

/**
 * A module loaded later, once its texts are in too. The build makes every
 * import() of a module of ours `withTexts(import(...), part)`, with the part
 * of the texts that module needs beyond what is read already ('' for none).
 */
export function withTexts<M>(module: Promise<M>, part: string): Promise<M> {
  return part ? Promise.all([module, need(part)]).then(([m]) => m) : module;
}

/** Languages found under another tag of ours: Norwegian under any of its tags; Serbian and Chinese in the script we have. */
const GOES_BY: Record<string, string> = { no: 'nb', nn: 'nb', sr: 'sr-Latn', zh: 'zh-Hans' };

/**
 * The language of ours a tag means, in any case and with `_` for `-`: the one
 * it names in whole, else the one of its first part ("de-AT" is de). The core
 * finds the same (crates/homesm-words/src/tags.rs), and tests/languages.test.mjs
 * holds the two to it.
 */
export function knownLanguage(tag: string | null | undefined, among = languages): string | undefined {
  if (!tag) return undefined;
  const find = (c: string) => among.find((l) => l.toLowerCase() === c.toLowerCase());
  const first = tag.trim().split(/[-_]/)[0]!.toLowerCase();
  return find(tag.trim()) ?? find(GOES_BY[first] ?? first);
}

/** What a folder has for each language, `<tag>.<ending>` each, from import.meta.glob: a language is added by adding its file. */
export const perLanguage = <M>(files: Record<string, () => Promise<M>>) => new Map(Object.entries(files).map(([path, load]) => [path.slice(path.lastIndexOf('/') + 1, path.lastIndexOf('.')), load]));

/** The language a page opens in: what the person chose, or was chosen in this browser (text/own.ts), else the browser's. */
export const preferredLanguage = () => knownLanguage(keptOwn().language) ?? browserLanguage();

/** The language for who chose none: the one kept for this browser, else the first of the browser's own we have. */
export function browserLanguage(): string {
  for (const l of [beneath(), ...(navigator.languages ?? [navigator.language])]) {
    const p = knownLanguage(l);
    if (p) return p;
  }
  return 'en';
}

/**
 * Switches the UI language, reading the texts of every part shown so far in
 * it first; `remember` keeps the choice in this browser (text/own.ts).
 */
export async function setLanguage(code: string, remember = false): Promise<void> {
  const target = knownLanguage(code) ?? 'en';
  const mine = ++changes;
  let names: string[];
  let dicts: Dict[];
  do {
    names = [...parts];
    dicts = await Promise.all(names.map((p) => texts(target, p)));
    // A part that arrived while reading is read in the new language too.
  } while (names.length !== parts.size);
  if (mine !== changes) return;
  plural = new Intl.PluralRules(target);
  merged = new Set(names);
  batch(() => {
    current.value = Object.assign({}, ...dicts) as Dict;
    lang.value = target;
  });
  document.documentElement.lang = target;
  if (remember) keepLanguage(target);
}

export type Vars = Record<string, string | number | null | undefined>;

/**
 * Translates a key. `{name}` placeholders are filled from `vars` (pass values
 * already formatted). With `count`, the plural form for that number is chosen.
 */
export function t(key: Key, vars?: Vars): string {
  const m: Msg | undefined = current.value[key];
  let s: string;
  if (typeof m === 'string') s = m;
  else if (m) {
    const n = Number(vars?.count ?? 0);
    s = m[plural.select(n) as keyof Plural] ?? m.other;
    // "One person" says 1 alone, though French counts 0 with the same form and Croatian 21.
    if (n !== 1 && s === m.one && !s.includes('{count}') && m.other.includes('{count}')) s = m.other;
  } else s = key;
  if (!vars) return s;
  return s.replace(/\{(\w+)\}/g, (whole, name: string) => {
    const v = vars[name];
    return v === undefined || v === null ? whole : String(v);
  });
}

/** Whether a dynamic key (an error code, a capability) has a text. */
export function has(key: string): key is Key {
  return Object.hasOwn(current.value, key);
}

/** What a fallback of `tx`, a word of the home's own, is in the language shown: only a demo knows (demo/start.tsx). */
let theirs: ((word: string) => string) | undefined;
export function useTheirWords(f: typeof theirs) {
  theirs = f;
}

/** Translates a dynamic key when it exists, else answers the fallback. */
export function tx(key: string, fallback: string, vars?: Vars): string {
  return has(key) ? t(key, vars) : theirs ? theirs(fallback) : fallback;
}
