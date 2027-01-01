// The text view (docs/contracts/rules.md, "The text view"): the same document
// written in a small syntax, and read back. Names stand for ids; a name that
// fits two things is refused. Expressions follow the grammar in rules.md;
// triggers and steps are one line each, nested steps indented under a line
// that ends with ":". Expressions are printed here, for the sentences too; a
// whole document in print.ts, loaded with the parser when the text view is
// first opened.
import { deviceById } from '../home/model';
import { places } from '../state/live';
import { people } from '../state/system';
import { isoSeconds, unitTable } from '../text/format';
import { zones } from '../people/whereabouts';
import { isBlank, isEmpty, type Expr, type Node, type Target } from './doc';
import { convOf, whoName } from './chat';
import { t } from '../text/t';

// ---------- printing ----------

export const q = (s: string) => `"${s.replace(/\\/g, '\\\\').replace(/"/g, '\\"')}"`;
export const br = (s: string) => `[${s}]`;

export function deviceText(id: string, part?: string): string {
  const d = deviceById.value.get(id);
  if (!d) return br(id);
  if (d.parts.length <= 1 || !part) return br(d.name);
  // A part by its name when that names one part only ("[Living room TV/Power]"), else by its id.
  const p = d.parts.find((x) => x.id === part);
  const named = p?.name && !p.name.includes('/') && d.parts.filter((x) => x.name === p.name).length === 1;
  return br(`${d.name}/${named ? p!.name : part}`);
}
/** A calendar a calendar trigger or function names: a device by its name, a holiday layer by its id. */
export const calendarText = (id: string) => (id.startsWith('holidays:') ? q(id) : deviceText(id));
export const placeText = (id: string) => br((places.value ?? []).find((p) => p.id === id)?.name ?? zones.value?.zones.find((z) => z.id === id)?.name ?? id);
export const personText = (id: string) => br((people.value ?? []).find((p) => p.id === id)?.name ?? id);
/** A person or a group of people by name. */
export const whoText = (id: string) => br(whoName(id));
/**
 * A conversation as the text view writes it: `any`, its name for one the
 * reader is in, Family by its name also before the conversations are read (or
 * while chat is off), else its id as it is.
 */
export const convText = (ref: string | undefined) => (ref === 'any' ? 'any' : convOf(ref) ? br(convOf(ref)!.name) : ref === 'home' ? br(t('chat.family')) : (ref ?? '?_'));

export function printTarget(tg: Target | Node | undefined): string {
  if (!tg || isEmpty(tg)) return '?_';
  if (isBlank(tg)) return `?${tg.blank}`;
  const x = tg as Node;
  if (x.trigger) return 'trigger.part';
  if (x.place) return `every ${x.kind} in ${placeText(x.place)}${x.include_inner_places ? ' and inner places' : ''}`;
  return deviceText(x.device, x.part);
}

export function printRef(r: Node | undefined): string {
  if (!r || isEmpty(r)) return '?_';
  if (isBlank(r)) return `?${r.blank}`;
  if (r.place) return `${printTarget(r as Target)}.${r.capability}.${r.value}`;
  return `${deviceText(r.device, r.part)}.${r.capability}.${r.value}`;
}

export function durationText(iso: string): string {
  let s = Math.abs(isoSeconds(iso));
  if (Number.isNaN(s)) return iso;
  if (s > 0 && s < 1) return `${Math.round(s * 1000)} ms`;
  const out: string[] = [];
  for (const [u, n] of [
    ['d', 86400],
    ['h', 3600],
    ['min', 60],
    ['s', 1],
  ] as [string, number][]) {
    const k = Math.floor(s / n);
    if (k) out.push(`${k} ${u}`);
    s -= k * n;
  }
  return out.join(' ') || '0 s';
}

export function unitText(unit: string): string {
  const sym = unitTable.value[unit]?.symbol;
  return sym ?? unit;
}

const PREC: Record<string, number> = { or: 1, and: 2, not: 3, eq: 4, ne: 4, lt: 4, le: 4, gt: 4, ge: 4, between: 4, in: 4, add: 5, sub: 5, mul: 6, div: 6 };
const SYM: Record<string, string> = { eq: '==', ne: '!=', lt: '<', le: '<=', gt: '>', ge: '>=', add: '+', sub: '-', mul: '*', div: '/' };

export function printExpr(e: Expr | Node | undefined, outer = 0): string {
  if (!e || isEmpty(e)) return '?_';
  const x = e as Node;
  if (isBlank(x)) return `?${x.blank}`;
  if ('bool' in x) return String(x.bool);
  if ('number' in x) return x.unit && unitText(x.unit) ? `${x.number} ${unitText(x.unit)}` : String(x.number);
  if ('text' in x) return q(x.text);
  if ('option' in x) return x.option;
  if ('duration' in x) return durationText(x.duration);
  if ('time_of_day' in x) return x.time_of_day;
  if ('color' in x) return x.color.rgb ?? (x.color.hs ? `hs(${x.color.hs.join(', ')})` : `xy(${x.color.xy.join(', ')})`);
  if ('person' in x) return personText(x.person);
  if ('place' in x && typeof x.place === 'string' && !('kind' in x)) return placeText(x.place);
  if ('list' in x) return `[${(x.list as Expr[]).map((i) => printExpr(i)).join(', ')}]`;
  // Before 'value': a count names the value it counts in a key of that name.
  if ('count' in x || 'names' in x) {
    const f = 'count' in x ? 'count' : 'names';
    return `${f}(${printTarget(x[f])}, ${x.capability}.${x.value}${x.equals ? `, ${printExpr(x.equals)}` : ''})`;
  }
  if ('value' in x) return printRef(x.value);
  if ('about' in x) return `${printRef(x.of)}.${x.about}`;
  if ('history' in x) return `${x.history}(${printRef(x.of)}, ${durationText(x.over)})`;
  if ('var' in x) return `$${x.var}`;
  if ('trigger' in x) return `trigger.${x.trigger}`;
  if ('calendars' in x) return `calendars(${(x.calendars as string[]).map(calendarText).join(', ')})`;
  // A list a list's items are read from, by its name.
  if ('fn' in x && x.fn === 'list_items' && typeof (x.args as Node[] | undefined)?.[0]?.text === 'string' && deviceById.value.has((x.args as Node[])[0]!.text)) return `list_items(${deviceText((x.args as Node[])[0]!.text)})`;
  if ('fn' in x) return `${x.fn}(${((x.args as Expr[]) ?? []).map((a) => printExpr(a)).join(', ')})`;
  if ('op' in x) {
    const a = (x.args as Expr[]) ?? [];
    const p = PREC[x.op];
    let s: string;
    if (!p) return `${x.op}(${a.map((i) => printExpr(i)).join(', ')})`;
    if (x.op === 'not') s = `not ${printExpr(a[0], p)}`;
    else if (x.op === 'and' || x.op === 'or') s = a.map((i) => printExpr(i, p + 0.5)).join(` ${x.op} `);
    else if (x.op === 'between') s = `${printExpr(a[0], p + 0.5)} between ${printExpr(a[1], p + 0.5)} and ${printExpr(a[2], p + 0.5)}`;
    else if (x.op === 'in') s = `${printExpr(a[0], p + 0.5)} in ${printExpr(a[1], p + 0.5)}`;
    else s = `${printExpr(a[0], p)} ${SYM[x.op]} ${printExpr(a[1], p + 0.5)}`;
    return p < outer ? `(${s})` : s;
  }
  return '?';
}
