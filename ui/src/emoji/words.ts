// An emoji for a text, from its words: "Swimming" 🏊, "Zahnarzt" 🦷,
// "Anniversaire" 🎂, "水泳" 🏊. About 170 things a household's days hold.
// Each language of the UI has the beginnings of their words in a file of its
// own (words/<language>.ts: a line each, an emoji and its words). The UI
// language's are read at once; the browser's other languages and English only
// when a text has no word of those read, so a title in any of them finds its
// picture, and a home that needs one language loads one.
//
// A word of a text matches a beginning (one of three letters or fewer only
// the word itself, or with one letter more: "Oma", "Omas"); a beginning with
// a full stop is a whole word; one of six letters or more is also found
// inside a word, as German joins its words ("Kindergeburtstag" 🎂), and in a
// script that writes no spaces between words, or joins endings to them (Han,
// Kana, Hangul, Thai), any is; words joined by + match words that follow
// each other ("ice cream" 🍦, "ice skating" ⛸️). The first word of the text
// that matches decides, by the longest beginning it matches, but a feast (a
// birthday, Christmas) wins wherever its word stands ("Mum's birthday" 🎂),
// and a word that says little (a visit, a meeting, Mum, a trip) only where
// no other word names a thing ("Visit Oma" 👵, "Pack the swim bag" 🏊).
//
// Loaded when first used: an event's icon in the Calendar (its sheet, typed
// adding, the Kids view), and for anything else that suggests an emoji from
// a text, such as a chore's.
import { effect, signal } from '@preact/signals';
import { knownLanguage, lang, perLanguage } from '../text/t';

/** Every thing's emoji, the earlier winning a tie; ! before a feast's, ? before one whose word says little. */
const THINGS = `!🎂 !🎄 !🎅 !🐣 !🎃 🕯️ 🎉 🎁 🛒 🏫 🎒 📚 🧮 🧪 🌍 🗣️ 🎨 🎹 🎸 🎻
🥁 🎺 🎷 🪈 🎤 🎵 🩰 💃 ⚽ 🏀 🏐 🎾 🏓 🏒 ⛸️ ⛷️ 🛷 🏊 🚴 🥋
🤸 🏋️ 🧗 🏇 🐴 🧘 🏃 🛹 🛼 🛴 ⛵ 🚣 🤿 🏄 🎳 ⛳ 🥊 🤺 🏆 🏅
⛺ 🏕️ 🥾 🏖️ 🏔️ 🌳 🚶 🛝 🎠 🎡 🦁 🐶 🐱 🐟 🐾 🐄 👵 👴 ?👩 ?👨
👶 ?👪 ?🤝 ?🧑 !💒 ⛪ 🙏 🦷 💉 🏥 🩺 👓 💇 🛁 🚿 🪥 🛏️ 😴 🍕 🍔
🍝 🥐 🍽️ 🍦 🍰 🍪 🥞 🍫 🍎 🥕 🥗 🍣 🌮 🍿 ☕ 🍷 🍺 🍾 🍳 🧁
🎬 🎭 🎪 🏛️ 🖼️ 📖 🎮 🧩 🎲 ♟️ 🧸 🧱 📸 🧹 🧺 🗑️ ♻️ 🔧 🔑 📦
📮 🏦 💶 🧾 💼 ?📅 📞 💻 🤖 👩‍💻 📝 🎓 🧑‍🏫 🚗 🚌 🚆 ✈️ ?🧳 🏨 🛂
❄️ ☔ 👗 👟 🛍️ 💐 🚒 🚓 🌱 🧑‍🌾 🥚 💤 🎈`.split(/\s/);

const FILES = perLanguage(import.meta.glob<{ default: string }>('./words/*.ts'));

/** Scripts whose words are looked for anywhere in a run of letters. */
const ANYWHERE = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}\p{Script=Thai}]/u;

/** A beginning of a word; `whole`: only the word itself; `within`: also inside one. */
interface Stem {
  text: string;
  whole: boolean;
  within: boolean;
}

/** One thing: its emoji, how strongly it speaks (0 a feast, 1 a thing, 2 a word that says little) and the beginnings of its words. */
interface Entry {
  icon: string;
  rank: number;
  stems: Stem[][];
}

const entries: Entry[] = THINGS.map((s) => {
  const rank = s[0] === '!' ? 0 : s[0] === '?' ? 2 : 1;
  return { icon: rank === 1 ? s : s.slice(1), rank, stems: [] };
});

function stem(s: string): Stem {
  const whole = s.endsWith('.');
  const text = whole ? s.slice(0, -1) : s;
  return { text, whole, within: ANYWHERE.test(text) || (!whole && text.length >= 6) };
}

const learnt = new Map<string, Promise<void>>();
/** How many languages were read: what shows a text's emoji is drawn again once one more is. */
const read = signal(0);

/** Reads a language's words, once; a language that could not be read is tried again when next asked for. */
export function learn(language: string): Promise<void> {
  const load = FILES.get(language);
  if (!load) return Promise.resolve();
  let done = learnt.get(language);
  if (!done) {
    done = load().then(
      (m) => {
        for (const line of m.default.split('\n')) {
          const [icon, ...words] = line.split(' ');
          entries.find((e) => e.icon === icon)?.stems.push(...words.map((w) => w.split('+').map(stem)));
        }
        read.value++;
      },
      () => void learnt.delete(language),
    );
    learnt.set(language, done);
  }
  return done;
}

effect(() => void learn(lang.value));
// The module is there once its words are.
await learn(lang.peek());

/** Whether a word of a text is one of a thing's. */
function matches(word: string | undefined, { text, whole, within }: Stem): boolean {
  if (!word) return false;
  if (within) return word.includes(text);
  if (whole) return word === text;
  return word.startsWith(text) && (text.length > 3 || word.length <= text.length + 1);
}

/** The words of a text, in lower case; a vowel sign of Thai belongs to its word. */
const wordsOf = (text: string) =>
  text
    .normalize('NFC')
    .toLocaleLowerCase()
    .split(/[^\p{L}\p{M}\p{N}]+/u)
    .filter(Boolean);

/** How much of the words from the `i`th on a thing's longest beginning matches, in letters; 0 when none does. */
const held = (e: Entry, words: string[], i: number) =>
  Math.max(0, ...e.stems.filter((parts) => parts.every((p, k) => matches(words[i + k], p))).map((parts) => parts.reduce((n, p) => n + p.text.length, 0)));

/** Every emoji a text's words suggest: the feasts, then the things in the order of its words, then the words that say little. */
export function iconsFor(text: string): string[] {
  void read.value;
  const words = wordsOf(text);
  const found: Entry[] = [];
  words.forEach((_, i) => {
    const here = entries.map((e) => ({ e, n: held(e, words, i) })).filter((h) => h.n > 0);
    for (const { e } of here.sort((a, b) => b.n - a.n)) if (!found.includes(e)) found.push(e);
  });
  if (words.length && !found.length) for (const l of [...(globalThis.navigator?.languages ?? []), 'en']) void learn(knownLanguage(l) ?? 'en');
  return found.sort((a, b) => a.rank - b.rank).map((e) => e.icon);
}

/** The emoji a text suggests: a feast's, else its first word that names a thing, else a word that says little; none when no word does. */
export const iconFor = (text: string): string | undefined => iconsFor(text)[0];
