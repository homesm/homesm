// How wide a line of text is drawn in the UI's font (system-ui and its
// fallbacks), estimated from the widths of its letters, a little on the wide
// side: for placing words in SVG (a chart's ticks, the flow picture's labels),
// where nothing can be measured before it is drawn. Pure, so a layout is the
// same in the tests as in the browser.

const NARROW = new Set("il.,:;'|!ıіїI ");
const HALF = new Set('fjtr()[]/-');
const WIDE = new Set('mwMW%@ЖШЩЮжшщюмМ—');

/** Written without spaces between the words, which only a dictionary tells apart. */
const UNSPACED = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Thai}]/u;
/** As wide as high: Chinese, Japanese and Korean, and their signs. */
const SQUARE = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}\u3000-\u303f\uff01-\uff60]/u;

/** One letter's width, in em; none for a mark above or below another. */
function em(ch: string): number {
  if (ch >= '\u0e00') {
    if (/\p{M}/u.test(ch)) return 0;
    if (SQUARE.test(ch)) return 1;
  }
  if (NARROW.has(ch)) return 0.28;
  if (HALF.has(ch)) return 0.36;
  if (WIDE.has(ch)) return 0.88;
  if (ch >= '0' && ch <= '9') return 0.58;
  if (ch !== ch.toLowerCase()) return 0.68;
  return 0.56;
}

/** The width in pixels of `text` at `size` px; `bold` for semibold and bold, a little wider. */
export function textWidth(text: string, size: number, bold = false): number {
  let w = 0;
  for (const ch of text) w += em(ch);
  return w * size * (bold ? 1.06 : 1);
}

let segments: Record<'word' | 'grapheme', Intl.Segmenter> | undefined;
/** Where a text written without spaces may be broken: at its words, a sign that ends one with it; else at its letters, each with its marks. Between any letters in a browser that cannot tell (Firefox before 125). */
function pieces(text: string, at: 'word' | 'grapheme'): string[] {
  if (!Intl.Segmenter) return Array.from(text);
  segments ??= { word: new Intl.Segmenter(undefined, { granularity: 'word' }), grapheme: new Intl.Segmenter(undefined, { granularity: 'grapheme' }) };
  const out: string[] = [];
  for (const s of segments[at].segment(text)) {
    if (out.length && at === 'word' && !s.isWordLike) out[out.length - 1] += s.segment;
    else out.push(s.segment);
  }
  return out;
}

/**
 * Words wrapped to lines no wider than `room` px: at spaces; a word wider
 * than a whole line breaks where it must, at its own hyphens first, else
 * between letters with a hyphen at the end of each piece but its last, whose
 * last line is never one letter alone where the line before it can give it
 * one, keeping two letters of its own (never cut, nothing left out). Chinese,
 * Japanese and Thai, written without spaces, break between their words, and
 * no hyphen says so.
 */
export function wrapText(text: string, room: number, size: number, bold = false): string[] {
  const lines: string[] = [];
  let line = '';
  const fits = (s: string) => textWidth(s, size, bold) <= room;
  for (const word of text.split(/\s+/).filter(Boolean)) {
    const next = line ? `${line} ${word}` : word;
    if (fits(next)) {
      line = next;
      continue;
    }
    if (line) lines.push(line);
    line = '';
    const unspaced = UNSPACED.test(word);
    const hyphen = unspaced ? '' : '-';
    // A word longer than a line: its pieces between its own hyphens, as many on a line as fit.
    for (const piece of unspaced ? pieces(word, 'word') : word.split(/(?<=-)/)) {
      if (fits(line + piece)) {
        line += piece;
        continue;
      }
      if (line) lines.push(line);
      line = '';
      // A piece longer than a line: as many letters as fit on each with a hyphen after them.
      const letters = unspaced ? pieces(piece, 'grapheme') : [...piece];
      const from = lines.length;
      letters.forEach((ch, i) => {
        const end = i === letters.length - 1;
        if (line && !fits(line + ch + (end ? '' : hyphen))) {
          lines.push(line + hyphen);
          line = '';
        }
        line += ch;
      });
      // Never one letter alone: the letter before it comes down too.
      const before = lines[lines.length - 1];
      if (!unspaced && lines.length > from && [...line.replace(/-$/, '')].length < 2 && before && [...before].length > 3) {
        const kept = [...before.slice(0, -1)];
        lines[lines.length - 1] = `${kept.slice(0, -1).join('')}-`;
        line = kept[kept.length - 1] + line;
      }
    }
  }
  if (line || !lines.length) lines.push(line);
  return lines;
}
