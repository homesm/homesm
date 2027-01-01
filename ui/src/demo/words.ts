// A demo's story in another language (docs/development/ui.md, "A demo told in another language"). The
// demo is one home, told in English; its words are translated here, where they come in: every answer of
// the core and every message of the event connection passes `into` before a page or a store has it, and
// everything sent passes `back`, which puts the English in its place again. Loaded only in a demo whose
// story has the language shown (demo/start.tsx).
//
// What is replaced goes by field (`SAID`, `LISTS`, `VALUES`): words for people, never an id, a key, an
// option, a code or an address. A text is looked up whole; then as one the home puts together while it
// runs ("{device} is still open."), whose blanks are looked up in turn; then as a list with commas; then
// sentence by sentence. What is not found, or not found in every part, stays English as it is: no
// sentence is ever half translated.
import type { Door } from '../api/client';
import { t } from '../text/t';

/** The file of a language (`GET /demo/texts/{language}`). */
export interface DemoTexts {
  format: number;
  texts: Record<string, string>;
  called?: Record<string, string>;
}

/** Fields whose text is for people, wherever the API has them. */
const SAID = new Set(
  'name kids_name by_name title text alt label message description note notes summary reason place quantity prompt album artist model rule runs_on device_name event_title event_calendar event_place event_description'.split(' '),
);
/** Fields that are lists of such texts. */
const LISTS = new Set(['tags', 'labels', 'holidays', 'names', 'tested_with']);
/** The devices' values that are such texts; every other one is a number, an option or an address. */
const VALUES = new Set(['calendar.next_event', 'calendar.event', 'calendar.today', 'media_playback.title', 'media_playback.artist', 'media_playback.album', 'text.text', 'language_model.answer', 'workday.next_holiday', 'energy_storage.mode', 'printer.reasons']);
/** Where there is none: what a part can do, and what a person may. */
const NONE = new Set(['capabilities', 'limits', 'rights', 'effective']);
/** Where a `name` is what a rule calls something by. */
const KEYS = new Set(['parameters', 'variables', 'fields']);
/** Languages that put no blank between two sentences, and a comma of their own between two names. */
const CLOSE = new Set(['ja', 'zh-Hans']);
/** The core cuts a message's line in an overview here (crates/homesm-core/src/chat/body.rs, `LINE`). */
const LINE = 100;
/** Texts whose translation is kept, and those that have none. */
const KEPT = 4000;

/** What stands in a blank and needs no words: numbers, times, and amounts with their unit. */
const AMOUNT = /^(?:[A-Z]{3}[ \u00a0])?[-+–−£€$]?\d[\d.,:]*(?:[ \u00a0\u202f]?(?:%|°C|°F|[kMG]?Wh?|kWh|ppm|lx|hPa|km\/h|m\/s|mm|cm|m|km|min|h|s|A|V|l|[A-Z]{3}|p))?(?:[ \u00a0]?\/kWh)?(?: \d+[ \u00a0\u202f]?(?:min|s))?$/;
/** Days as the core writes them: "3–10 August", "28 December 2026 – 3 January 2027" (crates/homesm-core/src/calendar_rules/words.rs, `days`). */
const DAYS = /^(?:(\d{1,2})(?: ([A-Z][a-z]+))?(?: (\d{4}))? ?– ?)?(\d{1,2}) ([A-Z][a-z]+)(?: (\d{4}))?$/;
const MONTHS = 'January February March April May June July August September October November December'.split(' ');
const HOLE = '\0';

type Item = Record<string, unknown>;
const isItem = (v: unknown): v is Item => !!v && typeof v === 'object' && Object.getPrototypeOf(v) === Object.prototype;

interface Pattern {
  /** Its longest piece without a blank: a text without it is not this one. */
  piece: string;
  length: number;
  of: RegExp;
  blanks: string[];
  to: string;
}
/** A text with blanks as a rule holds it: which of the source's blanks stands where in the other language. */
type Shape = (string | number)[];

const pieces = (s: string) => s.split(/\{(\w+)\}/);
const cut = (s: string) => [...s].slice(0, LINE).join('');

/** The shape of a text with blanks, and its blanks' names. */
function shapeOf(s: string): { key: string; blanks: string[]; literal: string[] } {
  const all = pieces(s);
  const literal = all.filter((_, i) => i % 2 === 0);
  return { key: literal.join(HOLE), blanks: all.filter((_, i) => i % 2 === 1), literal };
}

/** `b` in the places of `a`'s blanks. */
const shape = (a: string[], b: string): Shape =>
  pieces(b)
    .map((p, i) => (i % 2 ? a.indexOf(p) : p))
    .filter((p) => p !== '');

export interface Words {
  /** A text in the visitor's language; as it is where there is none. */
  say(text: string): string;
  /** An answer or a message of the core, in the visitor's language. */
  into<T>(came: T): T;
  /** What is sent, in English again. */
  back<T>(sent: T): T;
}

export function wordsOf(tag: string, file: DemoTexts): Words {
  const whole = new Map(Object.entries(file.texts));
  const called = new Map(Object.entries(file.called ?? {}));
  const english = new Map<string, string>();
  const patterns: Pattern[] = [];
  const shapes = new Map<string, Shape>();
  const back = new Map<string, Shape>();
  for (const [en, to] of whole) {
    if (!/\{\w+\}/.test(en)) {
      if (!english.has(to)) english.set(to, en);
      continue;
    }
    const a = shapeOf(en);
    const b = shapeOf(to);
    // A blank that is missing would lose what the home said.
    if (!a.blanks.every((n) => b.blanks.includes(n)) || !b.blanks.every((n) => a.blanks.includes(n))) continue;
    shapes.set(a.key, shape(a.blanks, to));
    back.set(b.key, shape(b.blanks, en));
    const escaped = a.literal.map((p) => p.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
    patterns.push({ piece: a.literal.reduce((x, y) => (y.length > x.length ? y : x)), length: a.literal.join('').length, of: new RegExp(`^${escaped.join('([^]+?)')}$`, 'u'), blanks: a.blanks, to });
  }
  // The one that says most itself first: "{person} is home. Turn the alarm off?" before "{person} is home."
  patterns.sort((a, b) => b.length - a.length);
  const close = CLOSE.has(tag);
  const comma = close ? '、' : ', ';
  const point = new Intl.NumberFormat(tag).formatToParts(1.5).find((p) => p.type === 'decimal')?.value ?? '.';

  const known = new Map<string, string>();
  const say = (s: string): string => {
    const had = known.get(s);
    if (had !== undefined) return had;
    const found = find(s) ?? s;
    if (known.size >= KEPT) known.clear();
    known.set(s, found);
    return found;
  };

  function find(s: string): string | undefined {
    const exact = whole.get(s);
    if (exact !== undefined) return exact;
    if (!/[A-Za-z]{2}/.test(s)) return undefined;
    const inner = s.trim();
    if (inner !== s) {
      const f = inner ? find(inner) : undefined;
      return f === undefined ? undefined : s.replace(inner, () => f);
    }
    return mention(s) ?? pattern(s) ?? list(s) ?? sentences(s);
  }

  /** Someone, or the home, called in a chat: "@Home good night". */
  function mention(s: string): string | undefined {
    const m = /^@(\p{Lu}\p{L}*)(?:( +)([^]+))?$/u.exec(s);
    if (!m) return undefined;
    const who = m[1] === 'Home' ? t('chat.home') : whole.get(m[1]!);
    const rest = m[3] === undefined ? '' : find(m[3]);
    return who === undefined || rest === undefined ? undefined : `@${who}${m[2] ?? ''}${rest}`;
  }

  function pattern(s: string): string | undefined {
    for (const p of patterns) {
      if (s.length <= p.length || !s.includes(p.piece)) continue;
      const m = p.of.exec(s);
      if (!m) continue;
      const filled = p.blanks.map((name, i) => blank(name, m[i + 1]!));
      if (filled.includes(undefined)) continue;
      return p.to.replace(/\{(\w+)\}/g, (_, name: string) => filled[p.blanks.indexOf(name)]!);
    }
    return undefined;
  }

  /** What fills a blank; undefined for words there is no translation of. */
  function blank(name: string, s: string): string | undefined {
    if (name === 'called') return called.get(s) ?? whole.get(s);
    if (name === 'version') return s;
    if (name === 'days') return days(s);
    if (AMOUNT.test(s)) return s.replace(/(\d)\.(\d)/g, (_, a: string, b: string) => a + point + b);
    // A sign of its own before the words, as a wish has one.
    const sign = /^(\p{Extended_Pictographic}[\p{Extended_Pictographic}\u200d\ufe0f]* )([^]+)$/u.exec(s);
    if (sign) {
      const f = find(sign[2]!);
      return f === undefined ? undefined : sign[1] + f;
    }
    return find(s);
  }

  function days(s: string): string | undefined {
    const m = DAYS.exec(s);
    if (!m) return undefined;
    const [, from, month = m[5]!, year = m[6], to, last, end] = m;
    if (!MONTHS.includes(month) || !MONTHS.includes(last!)) return undefined;
    const day = (d: string, of: string, y = '2028') => Date.UTC(+y, MONTHS.indexOf(of), +d);
    const f = (named?: string) => new Intl.DateTimeFormat(tag, { day: 'numeric', month: 'long', year: named ? 'numeric' : undefined, calendar: 'gregory', timeZone: 'UTC' });
    if (!from) return f(end).format(day(to!, last!, end));
    const a = day(from, month, year);
    const b = day(to!, last!, end);
    // Their own form of days between two dates is digits and slashes.
    return close ? `${f(end).format(a)}～${f(year === end ? undefined : end).format(b)}` : f(end).formatRange(a, b);
  }

  /** Names or titles in a row, as a rule and a calendar's device join them: each of them, or none. */
  function list(s: string): string | undefined {
    for (const [between, with_] of [[', ', comma], [' · ', ' · ']] as const) {
      if (!s.includes(between)) continue;
      const all = s.split(between).map((x) => whole.get(x));
      if (!all.includes(undefined)) return all.join(with_);
    }
    return undefined;
  }

  function sentences(s: string): string | undefined {
    const all = s.split(/(?<=[.!?…])(\s+)/);
    if (all.length < 3) return undefined;
    let out = '';
    for (const [i, x] of all.entries()) {
      if (i % 2) out += close && x === ' ' ? '' : x;
      else if (x) {
        const f = whole.get(x) ?? pattern(x);
        if (f === undefined) return undefined;
        out += f;
      }
    }
    return out;
  }

  /** The beginnings of the texts that an overview shows only the beginning of. */
  let begun: Map<string, string> | undefined;
  function line(s: string): string {
    const f = say(s);
    if (f !== s || s.length < LINE) return f;
    begun ??= new Map([...whole].filter(([en]) => en.length > LINE).map(([en, to]) => [cut(en), cut(to)]));
    return begun.get(s) ?? s;
  }

  /** What a command's module saw. The simulated module lists the values it reports, which are the program's words: the whole says that it reported. */
  const evidence = (s: string) => {
    const f = say(s);
    if (f !== s) return f;
    const as = s.startsWith('The simulated device reported ') ? 'The simulated device reported it.' : s.startsWith('It played the clip') ? 'It played the clip.' : s;
    return whole.get(as) ?? s;
  };

  /** By a document's id, the English of what was said of it, for the ones that two English texts share. */
  const documents = new Map<string, Map<string, string>>();

  /** One way through what comes or goes: `forth` into the visitor's language, else back into English. */
  interface Way {
    forth: boolean;
    /** The rule, scene or recipe it stands in. */
    doc?: Map<string, string>;
    /** Inside what a trace keeps of a step's values: ids as often as words, and an id has no blank in it. */
    traced?: boolean;
    /** Inside what a rule compares: an id, an option or a word someone writes. */
    compared?: boolean;
  }
  function word(s: string, way: Way): string {
    if (way.traced && !s.includes(' ')) return s;
    if (!way.forth) return way.doc?.get(s) ?? english.get(s) ?? s;
    const said = say(s);
    if (said !== s) way.doc?.set(said, s);
    return said;
  }
  const walk = (v: unknown, key: string, way: Way): unknown => (Array.isArray(v) ? walkList(v, key, way) : isItem(v) ? walkItem(v, key, way) : v);

  function walkList(v: unknown[], key: string, way: Way): unknown[] {
    if (!v.length) return v;
    if (typeof v[0] === 'string') return LISTS.has(key) ? each(v, (x) => (typeof x === 'string' ? word(x, way) : x)) : v;
    let list = v;
    if (way.forth && key === 'parts') list = joined(list);
    else if (key !== 'args' && !way.compared) {
      const made = template(list, way);
      if (made) return made;
    }
    return each(list, (x) => walk(x, key, way));
  }

  function walkItem(v: Item, key: string, way: Way): Item {
    const { forth } = way;
    if (!way.traced && typeof v.id === 'string' && ('then' in v || 'when' in v || 'settings' in v || 'steps' in v || 'blanks' in v)) {
      let doc = documents.get(v.id);
      if (!doc) documents.set(v.id, (doc = new Map()));
      way = { ...way, doc };
    }
    // `join` alone puts texts together; every other operation compares or counts.
    if (!way.compared && typeof v.op === 'string' && v.op !== 'join') way = { ...way, compared: true };
    let out = v;
    for (const k in v) {
      const x = v[k];
      let y = x;
      if (typeof x === 'string') {
        if (SAID.has(k)) {
          if (k === 'text' ? !way.compared : k !== 'name' || !KEYS.has(key)) y = word(x, way);
        } else if (!forth) continue;
        else if (k === 'data') {
          if (VALUES.has(`${String(v.capability)}.${String(v.value)}`)) y = say(x);
        } else if (k === 'line') y = line(x);
        else if (k === 'evidence') y = evidence(x);
      } else if (x && typeof x === 'object' && !NONE.has(k)) y = walk(x, k, k === 'values' && 'result' in v ? { ...way, traced: true } : way);
      if (y === x) continue;
      if (out === v) out = { ...v };
      out[k] = y;
    }
    return out;
  }
  /** The list itself where nothing in it changed. */
  function each(list: unknown[], f: (x: unknown) => unknown): unknown[] {
    let out = list;
    for (let i = 0; i < list.length; i++) {
      const x = list[i];
      const y = f(x);
      if (y === x) continue;
      if (out === list) out = [...list];
      out[i] = y;
    }
    return out;
  }

  /** A message's parts, as a rule sends each piece of its text for itself: pieces of text side by side are one. */
  function joined(parts: unknown[]): unknown[] {
    const isText = (p: unknown): p is Item & { text: string } => isItem(p) && p.kind === 'text' && typeof p.text === 'string';
    if (!parts.some((p, i) => isText(p) && isText(parts[i + 1]))) return parts;
    const out: unknown[] = [];
    for (const p of parts) {
      const last = out[out.length - 1];
      if (isText(p) && isText(last)) {
        const text = last.text + p.text;
        out[out.length - 1] = { ...last, text, alt: text };
      } else out.push(p);
    }
    // Only where the whole has a translation: the pieces are as good otherwise.
    return out.some((p) => isText(p) && !parts.includes(p) && say(p.text) !== p.text) ? out : parts;
  }

  /** A text with blanks as a rule's document holds it, a list of texts and expressions, in the other language; none where the list is no such text or has no translation. */
  function template(list: unknown[], way: Way): unknown[] | undefined {
    if (!list.some((x) => isItem(x) && typeof x.text === 'string' && Object.keys(x).length === 1)) return undefined;
    let key = '';
    const fills: unknown[] = [];
    for (const x of list) {
      if (!isItem(x)) return undefined;
      if (typeof x.text === 'string') key += x.text;
      else {
        key += HOLE;
        fills.push(x);
      }
    }
    if (!fills.length) {
      const said = word(key, way);
      return said === key ? undefined : [{ text: said }];
    }
    return (way.forth ? shapes : back).get(key)?.map((p) => (typeof p === 'string' ? { text: p } : fills[p]));
  }

  return {
    say,
    into: <T>(came: T): T => walk(came, '', { forth: true }) as T,
    back: <T>(sent: T): T => walk(sent, '', { forth: false }) as T,
  };
}

/** A demo's door with the story's words: what is asked goes in English, what comes is in the visitor's language. */
export const inWords =
  (words: Words, door: Door): Door =>
  async (method, path, body, ask) => {
    // The system's form is held against what the page shows (demo/door.ts) and never sent.
    const sent = path === '/system' ? body : words.back(body);
    const came = await door(method, path, sent, ask);
    // The catalogue is the program's: the app has words of its own for it.
    return path === '/catalogue' ? came : words.into(came);
  };
