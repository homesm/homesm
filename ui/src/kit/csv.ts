// "Save as CSV" (docs/development/ui.md, "Charts" and "Energy"): rows made
// into a file in the page, with no call to the core. Comma-separated, a
// field quoted as RFC 4180 says (one holding a comma, a quote or a line end,
// its quotes doubled), lines ended by CR LF, in UTF-8 with a byte order mark
// so that a spreadsheet opens it in the right characters. A number is
// written as a number whatever the region's own way (a dot decimal, no group
// separators), a heading names the unit of its column's numbers, a text
// that a spreadsheet would read as a formula is kept text, and a file's name
// says what and which period it holds. A chunk of its own, loaded when a
// file is first asked for, so that neither a page nor the first load
// carries it.
import { addDays, addMonths, dayOf, homeZone } from '../calendar/time';

/** A column's heading with the unit its numbers are in, written "Measured (Wh)"; the heading alone with no unit (a count, words). */
export interface Heading {
  text: string;
  unit?: string;
}
/** A cell: a text as it is, a number as a number, a heading with its unit, nothing as an empty cell. */
export type Cell = string | number | Heading | null | undefined;

/** The byte order mark, first in the file: a spreadsheet then reads it as UTF-8. */
export const BOM = '\uFEFF';

/** A number as every spreadsheet reads it: a dot decimal, no group separators and no exponent, at most 6 decimals. */
export function csvNumber(v: number): string {
  if (!Number.isFinite(v)) return '';
  // Rounded to 6 decimals, as a float's last digits are noise; -0 is 0; from 1e21, where a number is written with an exponent, its whole digits.
  if (Math.abs(v) >= 1e21) return BigInt(Math.trunc(v)).toString();
  return String(Number(v.toFixed(6)) || 0);
}

/** A text a spreadsheet would take for a formula (=, +, -, @, a tab or a line end first) begins with an apostrophe, so it stays text. */
const asText = (s: string) => (/^[=+\-@\t\r]/.test(s) ? `'${s}` : s);

/** One field: a number written as one, a text quoted when it holds a comma, a quote or a line end. */
function field(c: Cell): string {
  if (c === null || c === undefined) return '';
  if (typeof c === 'number') return csvNumber(c);
  const s = asText(typeof c === 'string' ? c : c.unit ? `${c.text} (${c.unit})` : c.text);
  return /[",\r\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
}

/** The file's text: the byte order mark, then each row, its fields joined by commas, each line ended by CR LF. */
export const csv = (rows: Cell[][]) => BOM + rows.map((r) => r.map(field).join(',') + '\r\n').join('');

/** Words for a file's name: lower case, every run of what is not a letter or a digit one hyphen; "chart" when nothing is left. */
export const fileWord = (s: string) =>
  s
    .toLocaleLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, '-')
    .replace(/^-+|-+$/g, '') || 'chart';

/**
 * A period in a file's name, in the home's time zone: a day "2026-11-28", a
 * whole calendar month "2026-11", a whole year "2026", else its first and
 * last day "2026-11-23_2026-11-29". `to` is the end, not in the period.
 */
export function periodName(from: number, to: number, tz = homeZone()): string {
  const first = dayOf(from, tz);
  const last = dayOf(Math.max(from, to - 1), tz);
  if (first === last) return first;
  const after = addDays(last, 1);
  if (first.endsWith('-01-01') && after === `${Number(first.slice(0, 4)) + 1}-01-01`) return first.slice(0, 4);
  if (first.endsWith('-01') && after === addMonths(first, 1)) return first.slice(0, 7);
  return `${first}_${last}`;
}

/** A file's name by what it holds and the period: "energy-hours-2026-11-28.csv". */
export const fileName = (what: string, from: number, to: number, tz = homeZone()) => `${fileWord(what)}-${periodName(from, to, tz)}.csv`;

/** Saves rows through the browser's download, named by what they are and the period from `from` to `to`. */
export function saveCsv(what: string, from: number, to: number, rows: Cell[][]) {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([csv(rows)], { type: 'text/csv;charset=utf-8' }));
  a.download = fileName(what, from, to);
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 10_000);
}
