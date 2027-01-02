// Reading the text view back into a document (docs/contracts/rules.md, "The
// text view"). Loaded only when text is read back, so the editor itself
// stays small.
import { devices, places } from '../state/live';
import { people, catalogue } from '../state/system';
import { isoDuration, unitTable } from '../text/format';
import { t } from '../text/t';
import { zones } from '../people/whereabouts';
import { textPieces, type Doc, type Expr, type Node, type Target } from './doc';
import { routines, rules, scenes } from './state';
import { printExpr } from './text';
import { convs } from './chat';
import { groupName, groups } from '../people/groups';

export { printDoc } from './print';

// ---------- reading ----------

class ParseError extends Error {}
const fail = (msg: string): never => {
  throw new ParseError(msg);
};

type Tok = { k: 'num' | 'str' | 'name' | 'word' | 'sym' | 'time' | 'color' | 'var' | 'blank' | 'end'; v: string; n?: number };

const UNIT_RE = () => {
  const syms = Object.entries(unitTable.value).flatMap(([id, u]) => [id, u.symbol]);
  return syms.sort((a, b) => b.length - a.length);
};
const DUR: Record<string, number> = { ms: 0.001, s: 1, sec: 1, min: 60, h: 3600, d: 86400 };

function lex(src: string): Tok[] {
  const out: Tok[] = [];
  const units = UNIT_RE();
  let i = 0;
  while (i < src.length) {
    const c = src[i]!;
    if (/\s/.test(c)) {
      i++;
      continue;
    }
    const rest = src.slice(i);
    let m: RegExpExecArray | null;
    if ((m = /^\d\d:\d\d(?::\d\d)?(?![\d.])/.exec(rest))) {
      out.push({ k: 'time', v: m[0] });
      i += m[0].length;
    } else if ((m = /^#[0-9a-fA-F]{6}\b/.exec(rest))) {
      out.push({ k: 'color', v: m[0].toLowerCase() });
      i += m[0].length;
    } else if ((m = /^#[a-z_][a-z0-9_]*/.exec(rest))) {
      // A step by its id: `reply to #ask`.
      out.push({ k: 'word', v: m[0] });
      i += m[0].length;
    } else if ((m = /^\d+(?:\.\d+)?/.exec(rest))) {
      i += m[0].length;
      const tok: Tok = { k: 'num', v: m[0], n: Number(m[0]) };
      const after = src.slice(i).replace(/^ ?/, '');
      const gap = src.slice(i).startsWith(' ') ? 1 : 0;
      const d = /^(ms|sec|min|h|d|s)(?![\p{L}\d_])/u.exec(after);
      if (d) {
        tok.v = `dur:${d[1]}`;
        i += gap + d[1]!.length;
      } else {
        const u = units.find((x) => after.startsWith(x) && !/[\p{L}\d_]/u.test(after[x.length] ?? ''));
        if (u) {
          tok.v = `unit:${u}`;
          i += gap + u.length;
        }
      }
      out.push(tok);
    } else if (c === '"') {
      let j = i + 1;
      let s = '';
      while (j < src.length && src[j] !== '"') {
        if (src[j] === '\\') j++;
        s += src[j] ?? '';
        j++;
      }
      if (j >= src.length) fail(t('ed.text_unclosed'));
      out.push({ k: 'str', v: s });
      i = j + 1;
    } else if (c === '[') {
      // A name, unless it is a list: a list has a comma, or is not followed by "." and parses as values.
      let depth = 0;
      let j = i;
      for (; j < src.length; j++) {
        if (src[j] === '[') depth++;
        else if (src[j] === ']' && --depth === 0) break;
      }
      const inner = src.slice(i + 1, j);
      const isName = !/[[,"]/.test(inner) && !/^\s*(-?\d|true\b|false\b|\$|\?)/.test(inner) && inner.trim() !== '';
      if (isName) {
        out.push({ k: 'name', v: inner.trim() });
        i = j + 1;
      } else {
        out.push({ k: 'sym', v: '[' });
        i++;
      }
    } else if ((m = /^\$([a-z][a-z0-9_]*)/.exec(rest))) {
      out.push({ k: 'var', v: m[1]! });
      i += m[0].length;
    } else if ((m = /^\?([a-z_][a-z0-9_]*)/.exec(rest))) {
      out.push({ k: 'blank', v: m[1] === '_' ? 'fill_in' : m[1]! });
      i += m[0].length;
    } else if ((m = /^[\p{L}_][\p{L}\d_]*/u.exec(rest))) {
      out.push({ k: 'word', v: m[0] });
      i += m[0].length;
    } else if ((m = /^(==|!=|<=|>=|->|[<>+\-*/(),.:=\]])/.exec(rest))) {
      out.push({ k: 'sym', v: m[0] });
      i += m[0].length;
    } else fail(t('ed.text_unexpected', { what: c }));
  }
  out.push({ k: 'end', v: '' });
  return out;
}

function unique<T extends { name: string }>(list: T[], name: string, what: string): T {
  const hits = list.filter((x) => x.name.toLocaleLowerCase() === name.toLocaleLowerCase());
  if (hits.length > 1) fail(t('ed.text_two', { name }));
  if (!hits.length) fail(t('ed.text_unknown', { what, name }));
  return hits[0]!;
}

function findPart(name: string): { device: string; part: string } {
  const [dn, pn] = name.split('/');
  const d = unique(devices.value ?? [], dn!.trim(), t('ed.text_device'));
  if (pn) {
    const p = d.parts.find((x) => x.id === pn.trim() || x.name === pn.trim());
    if (!p) fail(t('ed.text_unknown', { what: t('ed.text_part'), name }));
    return { device: d.id, part: p!.id };
  }
  return { device: d.id, part: (d.parts.find((p) => p.id === 'main') ?? d.parts[0])?.id ?? 'main' };
}

const findPlace = (name: string) => unique(places.value ?? [], name, t('ed.text_place')).id;
/** Where a person may be: the home's place, or one of its zones on the map, by name. */
const findWhere = (name: string) => {
  const z = (zones.value?.zones ?? []).find((x) => x.name.toLowerCase() === name.toLowerCase());
  return z ? z.id : findPlace(name);
};
const findPerson = (name: string) => unique(people.value ?? [], name, t('ed.text_person')).id;
/** A person or a group of people, by name: where a rule names who writes, who is told, who is mentioned or whose answer counts. */
const findWho = (name: string) => unique([...(people.value ?? []).map((p) => ({ name: p.name, id: p.id })), ...(groups.value ?? []).map((g) => ({ name: groupName(g), id: g.id }))], name, t('ed.text_who')).id;
/** A conversation the reader is in, by name: Family is `home`, by its name also before the conversations are read (or while chat is off). */
const findConv = (name: string) => {
  const list = convs.value ?? [];
  if (!list.some((c) => c.ref === 'home') && name.toLocaleLowerCase() === t('chat.family').toLocaleLowerCase()) return 'home';
  return unique(list, name, t('ed.text_conversation')).ref;
};
/** A device by its name alone (a calendar, a list). */
const findDevice = (name: string) => unique(devices.value ?? [], name, t('ed.text_device')).id;
const findAuto = (list: Node[], name: string, what: string) => (list.find((x) => x.id === name) ?? unique(list as { name: string; id: string }[], name, what)).id as string;

function capId(name: string): string {
  const caps = catalogue.value?.capabilities ?? [];
  if (caps.some((c) => c.id === name)) return name;
  const pre = caps.filter((c) => c.id.startsWith(`${name}_`));
  if (pre.length === 1) return pre[0]!.id;
  return name;
}

function unitId(sym: string): string {
  for (const [id, u] of Object.entries(unitTable.value)) if (id === sym || u.symbol === sym) return id;
  return sym;
}

const FNS = new Set([
  ...['now', 'today_at', 'is_weekday', 'sun_is_up', 'anyone_home', 'everyone_away', 'everyone_home', 'everyone_asleep', 'person_home', 'person_asleep', 'person_at', 'people_home', 'visitors_home', 'on_holiday', 'in_time_range', 'random', 'quiet_hours', 'home_mode'],
  // Calendars, day types and lists (rules.md, "Calendars in rules").
  ...['calendar_has', 'next_event', 'events', 'busy', 'free_between', 'day_type', 'day_is', 'is_workday', 'public_holiday', 'school_day', 'list_items'],
]);
const OPFNS = new Set(['min', 'max', 'abs', 'round', 'clamp', 'contains', 'starts_with', 'ends_with', 'lower', 'upper', 'length', 'join']);
const HIST = new Set(['mean', 'min', 'max', 'sum', 'change', 'median', 'spread']);
/** The trigger's facts (rules.md, "Reading the home"), with a calendar event's. */
const FACTS = new Set(['id', 'at', 'value', 'previous_value', 'event', 'person', 'device', 'item', 'text', 'conversation', ...['id', 'occurrence', 'title', 'starts', 'ends', 'all_day', 'place', 'calendar', 'calendar_id', 'people', 'tags', 'busy', 'kind', 'origin', 'lists'].map((f) => `event_${f}`)]);
/** How a message trigger's words match, as the text view writes it. */
const WORDS_HOW: [string, string[]][] = [
  ['contains', ['has', 'the', 'word']],
  ['starts_with', ['starts', 'with']],
  ['equals', ['is', 'exactly']],
];
const CMP: Record<string, string> = { '==': 'eq', '!=': 'ne', '<': 'lt', '<=': 'le', '>': 'gt', '>=': 'ge' };

class P {
  i = 0;
  constructor(readonly toks: Tok[]) {}
  get peek() {
    return this.toks[this.i]!;
  }
  next() {
    return this.toks[this.i++]!;
  }
  is(v: string, k?: Tok['k']) {
    const x = this.peek;
    return x.v === v && (!k || x.k === k) && (x.k === 'sym' || x.k === 'word');
  }
  eat(v: string) {
    if (this.is(v)) return this.next();
    return null;
  }
  need(v: string) {
    if (!this.eat(v)) fail(t('ed.text_expected', { what: v, got: this.peek.v || t('ed.text_end') }));
  }
  word(): string {
    const x = this.next();
    if (x.k !== 'word') fail(t('ed.text_expected', { what: t('ed.text_a_word'), got: x.v || t('ed.text_end') }));
    return x.v;
  }
  done() {
    if (this.peek.k !== 'end') fail(t('ed.text_unexpected', { what: this.peek.v }));
  }

  expr(): Expr {
    return this.or();
  }
  or(): Expr {
    const a = [this.and()];
    while (this.eat('or')) a.push(this.and());
    return a.length > 1 ? ({ op: 'or', args: a } as Expr) : a[0]!;
  }
  and(): Expr {
    const a = [this.not()];
    while (this.eat('and')) a.push(this.not());
    return a.length > 1 ? ({ op: 'and', args: a } as Expr) : a[0]!;
  }
  not(): Expr {
    if (this.eat('not')) return { op: 'not', args: [this.not()] } as Expr;
    return this.compare();
  }
  compare(): Expr {
    const a = this.sum();
    const x = this.peek;
    if (x.k === 'sym' && CMP[x.v]) {
      this.next();
      return { op: CMP[x.v], args: [a, this.sum()] } as Expr;
    }
    if (this.eat('between')) {
      const lo = this.sum();
      this.need('and');
      return { op: 'between', args: [a, lo, this.sum()] } as Expr;
    }
    if (this.eat('in')) return { op: 'in', args: [a, this.atom()] } as Expr;
    return a;
  }
  sum(): Expr {
    let a = this.product();
    for (;;) {
      if (this.eat('+')) a = { op: 'add', args: [a, this.product()] } as Expr;
      else if (this.eat('-')) a = { op: 'sub', args: [a, this.product()] } as Expr;
      else return a;
    }
  }
  product(): Expr {
    let a = this.unary();
    for (;;) {
      if (this.eat('*')) a = { op: 'mul', args: [a, this.unary()] } as Expr;
      else if (this.eat('/')) a = { op: 'div', args: [a, this.unary()] } as Expr;
      else return a;
    }
  }
  unary(): Expr {
    if (this.eat('-')) {
      const x = this.atom() as Node;
      if ('number' in x) return { ...x, number: -x.number } as Expr;
      return { op: 'sub', args: [{ number: 0 }, x] } as Expr;
    }
    return this.atom();
  }
  /** A number, and with it a duration: 1 h 30 min. */
  numberish(first: Tok): Expr {
    if (first.v.startsWith('dur:')) {
      let secs = first.n! * DUR[first.v.slice(4)]!;
      while (this.peek.k === 'num' && this.peek.v.startsWith('dur:')) {
        const x = this.next();
        secs += x.n! * DUR[x.v.slice(4)]!;
      }
      return { duration: isoDuration(secs) } as Expr;
    }
    if (first.v.startsWith('unit:')) return { number: first.n!, unit: unitId(first.v.slice(5)) } as Expr;
    return { number: first.n! } as Expr;
  }
  ref(name: string): Node {
    const part = findPart(name);
    this.need('.');
    const cap = capId(this.word());
    this.need('.');
    return { ...part, capability: cap, value: this.word() };
  }
  target(): Target {
    const x = this.peek;
    if (x.k === 'blank') return { blank: this.next().v } as Target;
    if (this.eat('every')) {
      const kind = this.word();
      this.need('in');
      const n = this.next();
      if (n.k !== 'name') fail(t('ed.text_expected', { what: '[…]', got: n.v }));
      const place = findPlace(n.v);
      const inner = this.is('and') && this.toks[this.i + 1]?.v === 'inner';
      if (inner) {
        this.next();
        this.next();
        this.eat('places');
      }
      return { place, kind, ...(inner ? { include_inner_places: true } : {}) } as Target;
    }
    if (this.is('trigger') && this.toks[this.i + 2]?.v === 'part') {
      this.i += 3;
      return { trigger: 'part' } as Target;
    }
    const n = this.next();
    if (n.k !== 'name') fail(t('ed.text_expected', { what: '[…]', got: n.v || t('ed.text_end') }));
    return findPart(n.v) as Target;
  }
  call(name: string): Expr {
    this.need('(');
    if (name === 'calendars') {
      // calendars([Family], "holidays:GB-SCT"); calendars(): every calendar.
      const calendars: string[] = [];
      if (!this.eat(')')) {
        do calendars.push(this.calendarName());
        while (this.eat(','));
        this.need(')');
      }
      return { calendars } as Expr;
    }
    if (name === 'list_items' && this.peek.k === 'name') {
      const list = findDevice(this.next().v);
      this.need(')');
      return { fn: name, args: [{ text: list }] } as Expr;
    }
    if (name === 'count' || name === 'names') {
      let target: Target;
      if (this.peek.k === 'name' && this.toks[this.i + 1]?.v === ',') {
        const place = findPlace(this.next().v);
        this.need(',');
        target = { place, kind: this.word() } as Target;
      } else target = this.target();
      this.need(',');
      const cap = capId(this.word());
      this.need('.');
      const value = this.word();
      const equals = this.eat(',') ? this.expr() : undefined;
      this.need(')');
      return { [name]: target, capability: cap, value, ...(equals ? { equals } : {}) } as Expr;
    }
    if (name === 'person_at') {
      // person_at([Amy], [Work]): the second is where, not a person.
      const who = this.expr();
      this.need(',');
      const n = this.next();
      if (n.k !== 'name') fail(t('ed.text_expected', { what: '[…]', got: n.v || t('ed.text_end') }));
      this.need(')');
      return { fn: 'person_at', args: [who, { place: findWhere(n.v) }] } as Expr;
    }
    const args: Expr[] = [];
    if (!this.eat(')')) {
      do args.push(this.expr());
      while (this.eat(','));
      this.need(')');
    }
    const a0 = args[0] as Node | undefined;
    if (HIST.has(name) && args.length === 2 && a0?.value && (args[1] as Node).duration) return { history: name, of: a0.value, over: (args[1] as Node).duration } as Expr;
    if (FNS.has(name)) return { fn: name, ...(args.length ? { args } : {}) } as Expr;
    if (OPFNS.has(name)) return { op: name, args } as Expr;
    return fail(t('ed.text_unknown', { what: t('ed.text_function'), name }));
  }
  atom(): Expr {
    const x = this.next();
    switch (x.k) {
      case 'num':
        return this.numberish(x);
      case 'str':
        return { text: x.v } as Expr;
      case 'time':
        return { time_of_day: x.v } as Expr;
      case 'color':
        return { color: { rgb: x.v } } as Expr;
      case 'var':
        return { var: x.v } as Expr;
      case 'blank':
        return { blank: x.v } as Expr;
      case 'name': {
        if (this.is('.')) {
          const r = this.ref(x.v);
          if (this.is('.') && ['quality', 'unchanged_for', 'observed_at'].includes(this.toks[this.i + 1]?.v ?? '')) {
            this.next();
            return { about: this.word(), of: r } as Expr;
          }
          return { value: r } as Expr;
        }
        return { person: findPerson(x.v) } as Expr;
      }
      case 'word': {
        if (x.v === 'true' || x.v === 'false') return { bool: x.v === 'true' } as Expr;
        if (x.v === 'trigger' && this.eat('.')) {
          const f = this.word();
          if (!FACTS.has(f)) fail(t('ed.text_unknown', { what: t('ed.text_fact'), name: f }));
          return { trigger: f } as Expr;
        }
        if (this.is('(')) return this.call(x.v);
        return { option: x.v } as Expr;
      }
      case 'sym':
        if (x.v === '(') {
          const e = this.expr();
          this.need(')');
          return e;
        }
        if (x.v === '[') {
          const list: Expr[] = [];
          if (!this.eat(']')) {
            do list.push(this.expr());
            while (this.eat(','));
            this.need(']');
          }
          return { list } as Expr;
        }
    }
    return fail(t('ed.text_unexpected', { what: x.v || t('ed.text_end') }));
  }
  args(): Record<string, Expr> | undefined {
    if (!this.eat('(')) return undefined;
    const out: Record<string, Expr> = {};
    if (!this.eat(')')) {
      do {
        const k = this.word();
        this.need(':');
        out[k] = this.expr();
      } while (this.eat(','));
      this.need(')');
    }
    return out;
  }
  duration(): string {
    const e = this.atom() as Node;
    if (!e.duration) fail(t('ed.text_expected', { what: t('ed.text_a_duration'), got: printExpr(e) }));
    return e.duration;
  }
  text(): Node[] {
    const x = this.next();
    if (x.k !== 'str') fail(t('ed.text_expected', { what: '"…"', got: x.v || t('ed.text_end') }));
    const out: Node[] = [];
    const s = x.v;
    let buf = '';
    for (let i = 0; i < s.length; i++) {
      if (s[i] === '{' && s[i + 1] === '{') {
        buf += '{';
        i++;
      } else if (s[i] === '}' && s[i + 1] === '}') {
        buf += '}';
        i++;
      } else if (s[i] === '{') {
        const j = s.indexOf('}', i);
        if (j < 0) fail(t('ed.text_unclosed'));
        if (buf) out.push(...textPieces(buf));
        buf = '';
        out.push({ expr: exprOf(s.slice(i + 1, j)) });
        i = j;
      } else buf += s[i];
    }
    if (buf || !out.length) out.push(...textPieces(buf));
    return out;
  }

  trigger(): Node {
    let tr: Node;
    const x = this.peek;
    if (this.eat('event')) {
      const target = this.target();
      this.need('.');
      const capability = capId(this.word());
      this.need('.');
      const event = this.word();
      const data = this.args();
      tr = { kind: 'event', target, capability, event, ...(data ? { data } : {}) };
    } else if (x.v === 'at' && x.k === 'word') {
      this.next();
      const at = this.next();
      if (at.k !== 'time' && at.k !== 'name') fail(t('ed.text_expected', { what: '07:00', got: at.v }));
      const days: string[] = [];
      // At a time, or at the time a value holds: at [Alarm time].date_time.time
      const when = at.k === 'name' ? this.ref(at.v) : at.v;
      if (this.eat('on')) do days.push(this.word());
      while (this.eat(','));
      tr = { kind: 'time', at: when, ...(days.length ? { days } : {}) };
    } else if (['sunrise', 'sunset', 'dawn', 'dusk'].includes(x.v) && x.k === 'word') {
      this.next();
      let offset: string | undefined;
      if (this.peek.k === 'num') {
        const d = this.duration();
        const dir = this.word();
        offset = dir === 'before' ? `-${d}` : d;
      }
      tr = { kind: 'sun', event: x.v, ...(offset ? { offset } : {}) };
    } else if ((x.v === 'anyone' || x.v === 'everyone' || x.v === 'visitors') && x.k === 'word') {
      this.next();
      const change = this.change();
      tr = { kind: 'presence', who: x.v, change, place: this.placeName() };
    } else if (x.v === 'the' && x.k === 'word' && (this.toks[this.i + 1]?.v === 'first' || this.toks[this.i + 1]?.v === 'last')) {
      this.next();
      const which = this.word();
      let who: string | string[] = 'anyone';
      if (this.eat('of')) who = this.eat('visitors') ? 'visitors' : this.people();
      else this.need('person');
      const change = this.change();
      tr = { kind: 'presence', who, which, change, place: this.placeName() };
    } else if (this.writesAhead()) {
      tr = this.message();
    } else if (x.k === 'name' && this.toks[this.i + 1]?.v !== '.') {
      const who = this.people();
      const change = this.change();
      tr = { kind: 'presence', who, change, place: this.placeName() };
    } else if (this.eat('system')) {
      const event = this.word();
      tr = { kind: 'system', event };
      if (this.peek.k === 'word' && event.startsWith('module')) tr.module = this.word();
      if (this.peek.k === 'name') tr.device = findPart(this.next().v).device;
    } else if (this.eat('webhook')) tr = { kind: 'webhook', webhook: this.word() };
    else if (x.v === 'calendar' && x.k === 'word' && this.toks[this.i + 1]?.v !== '.' && this.toks[this.i + 1]?.v !== '(') {
      this.next();
      tr = this.calendarTrigger();
    }
    else if (x.v === 'home' && x.k === 'word' && this.toks[this.i + 1]?.v === 'mode') {
      // home mode changes [from home] [to night]
      this.next();
      this.next();
      this.need('changes');
      tr = { kind: 'home_mode' };
      const mode = () => {
        const m = this.word();
        if (!['home', 'away', 'night', 'holiday'].includes(m)) fail(t('ed.text_expected', { what: 'home, away, night, holiday', got: m }));
        return m;
      };
      if (this.eat('from')) tr.from = mode();
      if (this.eat('to')) tr.to = mode();
    }
    else if ((this.is('lowest') || this.is('highest')) && this.toks[this.i + 2]?.v === 'hours') {
      // lowest 3 hours [in a row] of [Device].cap.value [from 22:00] until 07:00
      const pick = this.word();
      const n = this.next();
      this.need('hours');
      tr = { kind: 'best_hours', pick, hours: Number(n.v) };
      if (this.eat('in')) {
        this.need('a');
        this.need('row');
        tr.in_a_row = true;
      }
      this.need('of');
      const d = this.next();
      if (d.k !== 'name') fail(t('ed.text_expected', { what: '[…]', got: d.v || t('ed.text_end') }));
      tr.device = findPart(d.v).device;
      this.need('.');
      tr.capability = capId(this.word());
      this.need('.');
      tr.value = this.word();
      if (this.eat('from')) tr.from = this.next().v;
      this.need('until');
      tr.until = this.next().v;
    }
    else if (this.is('every')) {
      // every <kind> in [Place] [and inner places].cap.value changes ...
      const g = this.target() as Node;
      this.need('.');
      const capability = capId(this.word());
      this.need('.');
      const value = this.word();
      this.need('changes');
      tr = { kind: 'value_changes', value: { ...g, capability, value } };
      if (this.eat('from')) tr.from = this.compareOperand();
      if (this.eat('to')) tr.to = this.compareOperand();
    } else {
      const start = this.i;
      const tok = this.peek;
      let isChange = false;
      if (tok.k === 'name' || tok.k === 'blank') {
        // [Name].cap.value changes ...
        let j = this.i + (tok.k === 'name' ? 6 : 1);
        isChange = this.toks[j]?.v === 'changes';
        if (!isChange && tok.k === 'name') j = this.i + 5;
        isChange = isChange || this.toks[j]?.v === 'changes';
      }
      if (isChange) {
        const value = tok.k === 'blank' ? { blank: this.next().v } : this.ref(this.next().v);
        this.need('changes');
        tr = { kind: 'value_changes', value };
        if (this.eat('from')) tr.from = this.compareOperand();
        if (this.eat('to')) tr.to = this.compareOperand();
      } else {
        this.i = start;
        tr = { kind: 'becomes_true', expr: this.expr() };
      }
    }
    if (this.eat('for')) tr.for = this.peek.k === 'blank' ? { blank: this.next().v } : this.duration();
    return tr;
  }
  compareOperand(): Expr {
    return this.sum();
  }
  /** Whether the line is a message trigger: `someone writes …`, or names and then `writes`. */
  writesAhead(): boolean {
    let j = this.i;
    if (this.toks[j]?.k === 'word' && this.toks[j]!.v === 'someone') return this.toks[j + 1]?.v === 'writes';
    if (this.toks[j]?.k !== 'name') return false;
    while (this.toks[j]?.k === 'name') {
      j++;
      if (this.toks[j]?.v !== ',') break;
      j++;
    }
    return this.toks[j]?.k === 'word' && this.toks[j]!.v === 'writes';
  }
  /** someone|[Amy], [Hosts] writes [has the word|starts with|is exactly "…"[, "…"]] [to Home] in [Family]|any|cv_… [with a picture|without a picture] */
  message(): Node {
    const tr: Node = { kind: 'message' };
    if (!this.eat('someone')) tr.from = this.who();
    this.need('writes');
    for (const [k, words] of WORDS_HOW)
      if (this.is(words[0]!) && words.every((w, n) => this.toks[this.i + n]?.v === w)) {
        this.i += words.length;
        tr.words = { [k]: this.strings() };
        break;
      }
    // "to Home" says what the home hears; it changes nothing in the document.
    if (this.eat('to')) this.need('Home');
    this.need('in');
    tr.in = this.conv(true);
    if (this.eat('with')) {
      this.need('a');
      this.need('picture');
      tr.with_picture = true;
    } else if (this.eat('without')) {
      this.need('a');
      this.need('picture');
      tr.with_picture = false;
    }
    return tr;
  }
  /** "a", "b": texts after a comma each. */
  strings(): string[] {
    const out: string[] = [];
    do {
      const s = this.next();
      if (s.k !== 'str') fail(t('ed.text_expected', { what: '"…"', got: s.v || t('ed.text_end') }));
      out.push(s.v);
    } while (this.is(',') && this.toks[this.i + 1]?.k === 'str' && this.eat(','));
    return out;
  }
  /** [Amy], [Kids]: people and groups of people. */
  who(): string[] {
    const out: string[] = [];
    do {
      const n = this.next();
      if (n.k !== 'name') fail(t('ed.text_expected', { what: '[…]', got: n.v || t('ed.text_end') }));
      out.push(findWho(n.v));
      // A comma goes on to the next name only: `answer from [Amy], stop on failure` ends the list.
    } while (this.is(',') && this.toks[this.i + 1]?.k === 'name' && this.eat(','));
    return out;
  }
  /** A conversation: [Name] of one the reader is in, its id (cv_…) for one they are not in, or `any` where a trigger may hear any. */
  conv(any: boolean): string {
    const n = this.next();
    if (n.k === 'name') return findConv(n.v);
    if (n.k === 'word' && (/^cv_[a-z0-9]{1,30}$/.test(n.v) || (any && n.v === 'any'))) return n.v;
    return fail(t('ed.text_expected', { what: any ? '[…], any' : '[…]', got: n.v || t('ed.text_end') }));
  }
  /** A variable that keeps something: $name. */
  variable(): string {
    const v = this.next();
    if (v.k !== 'var') fail(t('ed.text_expected', { what: '$name', got: v.v || t('ed.text_end') }));
    return v.v;
  }
  /** buttons ("Label" -> answer, "Label" -> routine [Name]) */
  buttons(): Node[] {
    this.need('(');
    const out: Node[] = [];
    do {
      const label = this.next().v;
      this.need('->');
      if (this.eat('routine')) {
        const n = this.next();
        out.push({ label, routine: n.k === 'name' ? findAuto(routines.value, n.v, t('ed.text_routine')) : n.v });
      } else out.push({ label, answer: this.word() });
    } while (this.eat(','));
    this.need(')');
    return out;
  }
  /** A calendar by its name, or a holiday layer by its id in quotes. */
  calendarName(): string {
    const n = this.next();
    if (n.k === 'str') return n.v;
    if (n.k !== 'name') fail(t('ed.text_expected', { what: '[…]', got: n.v || t('ed.text_end') }));
    return findDevice(n.v);
  }
  /** ("a", "b") */
  texts(): string[] {
    this.need('(');
    const out: string[] = [];
    do {
      const x = this.next();
      if (x.k !== 'str') fail(t('ed.text_expected', { what: '"…"', got: x.v || t('ed.text_end') }));
      out.push(x.v);
    } while (this.eat(','));
    this.need(')');
    return out;
  }
  /** (a, b) */
  words(): string[] {
    this.need('(');
    const out: string[] = [];
    do out.push(this.word());
    while (this.eat(','));
    this.need(')');
    return out;
  }
  /** A calendar trigger after its word (rules.md, "The text view"): its calendars, its moment, then its filters. */
  calendarTrigger(): Node {
    const calendars: string[] = [];
    while (this.peek.k === 'name' || this.peek.k === 'str') {
      calendars.push(this.calendarName());
      if (!this.eat(',')) break;
    }
    const tr: Node = { kind: 'calendar', ...(calendars.length ? { calendars } : {}) };
    const m = this.word();
    const person = () => {
      if (this.peek.k === 'name') tr.person = findPerson(this.next().v);
    };
    switch (m) {
      case 'starts':
      case 'ends':
        tr.moment = m;
        if (this.peek.k === 'num') {
          const d = this.duration();
          tr.offset = this.word() === 'before' ? `-${d}` : d;
        }
        break;
      case 'day':
        if (this.eat('type')) {
          tr.moment = 'day_type';
          person();
          if (this.eat('to')) tr.to = this.word();
        } else {
          tr.moment = 'day';
          const neg = !!this.eat('-');
          const n = this.next();
          if (n.k !== 'num') fail(t('ed.text_expected', { what: '-1, 0, 1', got: n.v || t('ed.text_end') }));
          tr.day = neg ? -n.n! : n.n!;
          if (this.eat('of')) tr.of = this.word();
          this.need('at');
          const at = this.next();
          if (at.k !== 'time') fail(t('ed.text_expected', { what: '19:00', got: at.v || t('ed.text_end') }));
          tr.at = at.v;
        }
        break;
      case 'changed':
        tr.moment = m;
        if (this.is('(')) tr.fields = this.words();
        break;
      case 'busy':
      case 'free':
        tr.moment = m;
        person();
        if (this.eat('gap')) tr.gap = this.duration();
        break;
      case 'reminder':
      case 'added':
      case 'removed':
        tr.moment = m;
        break;
      default:
        fail(t('ed.text_expected', { what: 'starts, ends, day, reminder, added, changed, removed, busy, free', got: m }));
    }
    while (this.eat(',')) {
      const f = this.word();
      if (f === 'for') {
        this.need('(');
        tr.people = this.people();
        this.need(')');
      } else if (f === 'tags') tr.tags = this.texts();
      else if (f === 'place') {
        const x = this.next();
        if (x.k !== 'str') fail(t('ed.text_expected', { what: '"…"', got: x.v || t('ed.text_end') }));
        tr.place = x.v;
      } else if (f === 'all') {
        this.need('day');
        tr.all_day = true;
      } else if (f === 'timed') tr.all_day = false;
      else if (f === 'busy' || f === 'free') {
        this.need('only');
        tr.busy = f === 'busy';
      } else if (f === 'status') tr.status = this.words();
      else if (f === 'words') tr.words = { match: this.word(), words: this.texts() };
      else if (f === 'skip') {
        if (this.eat('none')) tr.skip = 'none';
        else {
          this.need('any');
          this.need('rule');
          tr.skip = 'any_rule';
        }
      } else if (f === 'catch') {
        this.need('up');
        if (this.eat('skip')) tr.catch_up = { policy: 'skip' };
        else {
          this.need('late');
          tr.catch_up = { policy: 'late', ...(this.peek.k === 'num' ? { within: this.duration() } : {}) };
        }
      } else if (f === 'events') tr.events = this.texts();
      else fail(t('ed.text_unexpected', { what: f }));
    }
    return tr;
  }
  /** [Amy], [Bo] */
  people(): string[] {
    const who: string[] = [];
    do {
      const n = this.next();
      if (n.k !== 'name') fail(t('ed.text_expected', { what: '[…]', got: n.v || t('ed.text_end') }));
      who.push(findPerson(n.v));
    } while (this.eat(','));
    return who;
  }
  /** arrives, leaves, falls asleep, wakes up */
  change(): string {
    const w = this.word();
    if (w === 'falls') {
      this.need('asleep');
      return 'falls_asleep';
    }
    if (w === 'wakes') {
      this.need('up');
      return 'wakes_up';
    }
    if (w !== 'arrives' && w !== 'leaves') fail(t('ed.text_expected', { what: 'arrives, leaves, falls asleep, wakes up', got: w }));
    return w;
  }
  placeName(): string {
    const n = this.next();
    if (n.k !== 'name') fail(t('ed.text_expected', { what: '[…]', got: n.v || t('ed.text_end') }));
    return findWhere(n.v);
  }
}

function exprOf(src: string): Expr {
  const p = new P(lex(src));
  const e = p.expr();
  p.done();
  return e;
}

/** An expression from text, for the expression blank. */
export function parseExprText(src: string): { expr: Expr } | { error: string } {
  try {
    return { expr: exprOf(src) };
  } catch (e) {
    return { error: e instanceof ParseError ? e.message : String(e) };
  }
}

interface Line {
  n: number;
  ind: number;
  text: string;
}

function parseStepLine(src: string): Node {
  let s = src;
  const step: Node = {};
  if (s.startsWith('skip ')) {
    step.enabled = false;
    s = s.slice(5);
  }
  const p = new P(lex(s));
  const w = p.word();
  // A send_message line takes only ', stop on failure' (rules.md, "The text view").
  const opts = (onlyStop = false) => {
    while (p.eat(',')) {
      if (onlyStop && !p.is('stop')) fail(t('ed.text_unexpected', { what: p.peek.v }));
      if (p.eat('without')) {
        p.need('waiting');
        step[step.do === 'run_routine' ? 'wait' : 'wait_for_outcome'] = false;
      } else if (p.eat('at')) {
        p.need('most');
        if (step.do !== 'repeat') step.timeout = p.duration();
        else {
          // "at most 10" passes, or "at most 1 h in all".
          const a = p.atom() as Node;
          if (a.duration) {
            p.need('in');
            p.need('all');
            step.timeout = a.duration;
          } else step.max = a.number;
        }
      } else if (p.eat('retry')) {
        // "retry 2 times every 30 s"
        const n = (p.atom() as Node).number;
        if (!p.eat('times')) p.need('time');
        p.need('every');
        step.retry = { times: n, gap: p.duration() };
      } else if (p.eat('then')) {
        p.need('stop');
        step.on_timeout = 'stop';
      } else if (p.eat('stop')) {
        p.need('on');
        p.need('failure');
        step.on_failure = 'stop';
      } else fail(t('ed.text_unexpected', { what: p.peek.v }));
    }
  };
  switch (w) {
    case 'command': {
      step.do = 'command';
      step.target = p.target();
      p.need(':');
      step.capability = capId(p.word());
      p.need('.');
      step.command = p.word();
      const a = p.args();
      if (a) step.args = a;
      opts();
      break;
    }
    case 'delay':
      step.do = 'delay';
      step.for = p.expr();
      break;
    case 'wait':
      if (p.eat('until')) {
        step.do = 'wait_until';
        step.expr = p.expr();
        if (p.eat('for')) step.for = p.duration();
      } else {
        p.need('for');
        step.do = 'wait_for';
        const tr = p.trigger();
        step.trigger = { id: 'event', ...tr };
      }
      opts();
      if (!step.timeout) fail(t('ed.text_needs_limit'));
      break;
    case 'if':
      step.do = 'if';
      step.branches = [{ when: p.expr(), then: [] }];
      p.need(':');
      break;
    case 'repeat':
      step.do = 'repeat';
      step.steps = [];
      if (p.eat('while')) step.while = p.expr();
      else if (p.eat('until')) step.until = p.expr();
      else if (p.eat('for')) {
        p.need('each');
        const v = p.next();
        if (v.k !== 'var') fail(t('ed.text_expected', { what: '$name', got: v.v }));
        p.need('in');
        step.for_each = { as: v.v, items: p.expr() };
      } else {
        step.count = p.sum();
        p.need('times');
      }
      opts();
      p.need(':');
      break;
    case 'parallel':
      step.do = 'parallel';
      step.branches = [];
      // parallel, continue after 1, stop the others:
      while (p.eat(',')) {
        if (p.eat('continue')) {
          p.need('after');
          const n = p.next();
          const k = n.n ?? 0;
          if (n.k !== 'num' || !Number.isInteger(k) || k < 1) fail(t('ed.text_expected', { what: '1, 2, 3 …', got: n.v || t('ed.text_end') }));
          step.continue_after = k;
        } else if (p.eat('stop')) {
          p.need('the');
          p.need('others');
          step.others = 'stop';
        } else if (p.eat('let')) {
          p.need('the');
          p.need('others');
          p.need('finish');
          step.others = 'finish';
        } else fail(t('ed.text_unexpected', { what: p.peek.v }));
      }
      p.need(':');
      break;
    case 'set': {
      if (p.eat('home')) {
        // set home mode night
        p.need('mode');
        step.do = 'set_home_mode';
        const m = p.word();
        if (!['home', 'away', 'night'].includes(m)) fail(t('ed.text_expected', { what: 'home, away, night', got: m }));
        step.mode = m;
        break;
      }
      step.do = 'set';
      const v = p.next();
      if (v.k !== 'var') fail(t('ed.text_expected', { what: '$name', got: v.v }));
      step.variable = v.v;
      p.need('=');
      step.value = p.expr();
      break;
    }
    case 'run': {
      p.need('routine');
      step.do = 'run_routine';
      const n = p.next();
      step.routine = n.k === 'name' ? findAuto(routines.value, n.v, t('ed.text_routine')) : n.v;
      const a = p.args();
      if (a) step.args = a;
      opts();
      break;
    }
    case 'apply': {
      p.need('scene');
      step.do = 'apply_scene';
      const n = p.next();
      step.scene = n.k === 'name' ? findAuto(scenes.value, n.v, t('ed.text_scene')) : n.v;
      if (p.eat('over')) step.transition = p.duration();
      break;
    }
    case 'snapshot': {
      step.do = 'snapshot';
      step.targets = [p.target()];
      while (p.eat(',')) step.targets.push(p.target());
      p.need('(');
      step.capabilities = [];
      do step.capabilities.push(capId(p.word()));
      while (p.eat(','));
      p.need(')');
      p.need('as');
      const v = p.next();
      if (v.k !== 'var') fail(t('ed.text_expected', { what: '$name', got: v.v }));
      step.into = v.v;
      break;
    }
    case 'restore': {
      step.do = 'restore';
      const v = p.next();
      if (v.k !== 'var') fail(t('ed.text_expected', { what: '$name', got: v.v }));
      step.from = v.v;
      if (p.eat('over')) step.transition = p.duration();
      break;
    }
    case 'notify': {
      step.do = 'notify';
      // People and groups of people, or everyone, everyone_home.
      if (p.peek.k === 'name') step.to = p.who();
      else step.to = p.word();
      step.message = p.text();
      for (;;) {
        if (p.eat('title')) step.title = p.text();
        else if (p.eat('important')) step.importance = 'high';
        else if (p.eat('quiet')) step.importance = 'low';
        else if (p.eat('picture')) step.picture = p.target();
        else if (p.eat('buttons')) step.actions = p.buttons();
        else if (p.eat('wait')) step.wait = p.duration();
        else if (p.eat('into')) step.answer_into = p.next().v;
        else break;
      }
      break;
    }
    case 'write':
    case 'reply': {
      // write in [Family]|reply "text {expr}" [mention everyone|[Amy], …] [reply to trigger|#step] [picture [Camera]|trigger.part]
      //   [buttons (…)] [quiet] [wait <d>] [into $x] [by into $who] [reply into $words] [answer from [Amy], …][, stop on failure]
      step.do = 'send_message';
      if (w === 'write') {
        p.need('in');
        step.to = p.conv(false);
      } else step.to = 'reply';
      step.text = p.text();
      for (;;) {
        if (p.eat('mention')) step.mention = p.eat('everyone') ? 'everyone' : p.who();
        else if (p.is('reply') && p.toks[p.i + 1]?.v === 'to') {
          p.i += 2;
          const x = p.next();
          if (x.k === 'word' && x.v === 'trigger') step.reply_to = 'trigger';
          else if ((x.k === 'word' || x.k === 'color') && x.v.startsWith('#')) step.reply_to = { step: x.v.slice(1) };
          else fail(t('ed.text_expected', { what: 'trigger, #step', got: x.v || t('ed.text_end') }));
        } else if (p.is('reply') && p.toks[p.i + 1]?.v === 'into') {
          p.i += 2;
          step.reply_into = p.variable();
        } else if (p.eat('picture')) step.picture = p.target();
        else if (p.eat('buttons')) step.actions = p.buttons();
        else if (p.eat('quiet')) step.quiet = true;
        else if (p.eat('wait')) step.wait = p.duration();
        else if (p.eat('into')) step.answer_into = p.variable();
        else if (p.is('by') && p.toks[p.i + 1]?.v === 'into') {
          p.i += 2;
          step.answered_by_into = p.variable();
        } else if (p.is('answer') && p.toks[p.i + 1]?.v === 'from') {
          p.i += 2;
          step.answer_from = p.who();
        } else break;
      }
      opts(true);
      break;
    }
    case 'turn': {
      step.do = 'switch_rule';
      p.need('rule');
      const n = p.next();
      step.rule = n.k === 'name' ? findAuto(rules.value, n.v, t('ed.text_rule')) : n.v;
      const on = p.word();
      if (on !== 'on' && on !== 'off') fail(t('ed.text_expected', { what: 'on, off', got: on }));
      step.on = on === 'on';
      break;
    }
    case 'say': {
      // say [Kitchen speaker], every speaker in [Living room]: "text" with [Voice], voice "Adam", volume 40
      step.do = 'say';
      step.on = [p.target()];
      while (p.eat(',')) step.on.push(p.target());
      p.need(':');
      step.text = p.text();
      p.need('with');
      step.voice = p.target();
      for (;;) {
        const after = p.toks[p.i + 1]?.v;
        if (!p.is(',') || (after !== 'voice' && after !== 'volume')) break;
        p.next();
        if (p.eat('voice')) {
          const n = p.next();
          if (n.k !== 'str') fail(t('ed.text_expected', { what: '"…"', got: n.v || t('ed.text_end') }));
          step.voice_name = n.v;
        } else {
          p.need('volume');
          const v = (p.atom() as Node).number;
          if (typeof v !== 'number' || v < 0 || v > 100) fail(t('ed.text_expected', { what: '0 … 100', got: String(v) }));
          step.volume = v;
        }
      }
      opts();
      break;
    }
    case 'mark': {
      step.do = 'presence';
      if (p.eat('everyone')) {
        p.need('at');
        p.need('home');
        step.person = 'everyone_home';
      } else {
        const n = p.next();
        if (n.k !== 'name') fail(t('ed.text_expected', { what: '[…]', got: n.v || t('ed.text_end') }));
        step.person = findPerson(n.v);
      }
      const set = p.word();
      if (!['home', 'away', 'asleep', 'awake'].includes(set)) fail(t('ed.text_expected', { what: 'home, away, asleep, awake', got: set }));
      step.set = set;
      break;
    }
    case 'request': {
      // request [Garden API] POST "/rooms/{value}" [header "X-Room" "living"] [body "{…}" [as "application/json"]] [into $reply][, at most 10 s][, stop on failure]
      step.do = 'web_request';
      step.service = p.target();
      const method = p.word().toUpperCase();
      if (!['GET', 'POST', 'PUT', 'PATCH', 'DELETE'].includes(method)) fail(t('ed.text_expected', { what: 'GET, POST, PUT, PATCH, DELETE', got: method }));
      step.method = method;
      if (p.peek.k === 'str') step.path = p.text();
      const headers: Node[] = [];
      for (;;) {
        if (p.eat('header')) {
          const n = p.text();
          headers.push({ name: (n[0] as Node | undefined)?.text ?? '', value: p.text() });
        } else if (p.eat('body')) step.body = p.text();
        else if (p.eat('as')) step.content_type = ((p.text()[0] as Node | undefined)?.text as string | undefined) ?? '';
        else if (p.eat('into')) {
          const v = p.next();
          if (v.k !== 'var') fail(t('ed.text_expected', { what: '$name', got: v.v }));
          step.into = v.v;
        } else break;
      }
      if (headers.length) step.headers = headers;
      opts();
      break;
    }
    case 'ask': {
      // ask [Claude] "question {value}" [words 25] [with tools [Notes] and [Files]] into $answer[, at most 30 s][, stop on failure]
      step.do = 'ask_ai';
      step.ai = p.target();
      step.prompt = p.text();
      if (p.eat('words')) step.max_words = (p.atom() as Node).number;
      if (p.eat('with')) {
        p.need('tools');
        const tools: string[] = [];
        do {
          const n = p.next();
          if (n.k !== 'name') fail(t('ed.text_expected', { what: '[…]', got: n.v || t('ed.text_end') }));
          tools.push((findPart(n.v) as Node).device as string);
        } while (p.eat('and'));
        step.tools = tools;
      }
      p.need('into');
      const v = p.next();
      if (v.k !== 'var') fail(t('ed.text_expected', { what: '$name', got: v.v }));
      step.into = v.v;
      opts();
      break;
    }
    case 'stop':
      if (p.eat('runs')) {
        step.do = 'stop_runs';
        p.need('of');
        const which = p.word();
        if (which !== 'rule' && which !== 'routine') fail(t('ed.text_expected', { what: 'rule, routine', got: which }));
        const n = p.next();
        const list = which === 'rule' ? rules.value : routines.value;
        step[which] = n.k === 'name' ? findAuto(list, n.v, t(which === 'rule' ? 'ed.text_rule' : 'ed.text_routine')) : n.v;
        break;
      }
      step.do = 'stop';
      if (p.peek.k === 'str') step.reason = p.next().v;
      if (p.eat('as')) {
        p.need('error');
        step.error = true;
      }
      break;
    default:
      fail(t('ed.text_unknown_step', { word: w }));
  }
  p.done();
  return step;
}

function parseBlock(lines: Line[], from: number, ind: number): [Node[], number] {
  const out: Node[] = [];
  let i = from;
  const err = (l: Line, m: string) => fail(t('ed.text_line', { line: l.n, message: m }));
  // A note goes with the step on the next line.
  let note: string | undefined;
  while (i < lines.length && lines[i]!.ind >= ind) {
    const l = lines[i]!;
    if (l.ind > ind) err(l, t('ed.text_indent'));
    const nm = /^note\s+"((?:[^"\\]|\\.)*)"$/.exec(l.text);
    if (nm) {
      note = nm[1]!.replace(/\\(.)/g, '$1');
      i++;
      continue;
    }
    if (/^else\b/.test(l.text)) break;
    if (/^branch\s*:$/.test(l.text)) break;
    if (/^timed out\s*:$/.test(l.text) || /^reminder after\b/.test(l.text) || /^failed\s*:$/.test(l.text)) break;
    let step: Node;
    try {
      step = parseStepLine(l.text);
    } catch (e) {
      return err(l, (e as Error).message);
    }
    i++;
    if (note !== undefined) {
      step.note = note;
      note = undefined;
    }
    const childInd = lines[i] && lines[i]!.ind > ind ? lines[i]!.ind : ind + 2;
    if (step.do === 'if') {
      [step.branches[0].then, i] = parseBlock(lines, i, childInd);
      while (i < lines.length && lines[i]!.ind === ind && /^else\b/.test(lines[i]!.text)) {
        const e = lines[i]!;
        const m = /^else\s+if\s+(.*):$/.exec(e.text);
        i++;
        const ci = lines[i] && lines[i]!.ind > ind ? lines[i]!.ind : ind + 2;
        let body: Node[];
        [body, i] = parseBlock(lines, i, ci);
        if (m) {
          let when: Expr;
          try {
            when = exprOf(m[1]!);
          } catch (x) {
            return err(e, (x as Error).message);
          }
          step.branches.push({ when, then: body });
        } else if (/^else\s*:$/.test(e.text)) step.else = body;
        else err(e, t('ed.text_unexpected', { what: e.text }));
      }
    } else if (step.do === 'repeat') [step.steps, i] = parseBlock(lines, i, childInd);
    else if ((step.do === 'command' || step.do === 'ask_ai' || step.do === 'web_request' || step.do === 'say' || step.do === 'send_message') && lines[i]?.ind === ind && /^failed\s*:$/.test(lines[i]!.text)) {
      i++;
      const ci = lines[i] && lines[i]!.ind > ind ? lines[i]!.ind : ind + 2;
      [step.failed, i] = parseBlock(lines, i, ci);
    } else if (step.do === 'wait_until' || step.do === 'wait_for') {
      // Its reminder and its steps for when the limit runs out, each a block after it.
      while (i < lines.length && lines[i]!.ind === ind && (/^timed out\s*:$/.test(lines[i]!.text) || /^reminder after\b/.test(lines[i]!.text))) {
        const h = lines[i]!;
        const rm = /^reminder after (.+):$/.exec(h.text);
        i++;
        const ci = lines[i] && lines[i]!.ind > ind ? lines[i]!.ind : ind + 2;
        let body: Node[];
        [body, i] = parseBlock(lines, i, ci);
        if (rm) {
          let after: Node;
          try {
            after = exprOf(rm[1]!) as Node;
          } catch (x) {
            return err(h, (x as Error).message);
          }
          if (!after.duration) err(h, t('ed.text_expected', { what: t('ed.text_a_duration'), got: rm[1]! }));
          step.reminder = { after: after.duration, steps: body };
        } else step.timed_out = body;
      }
    }
    else if (step.do === 'parallel') {
      while (i < lines.length && lines[i]!.ind > ind && /^branch\s*:$/.test(lines[i]!.text)) {
        const bi = lines[i]!.ind;
        i++;
        const ci = lines[i] && lines[i]!.ind > bi ? lines[i]!.ind : bi + 2;
        let body: Node[];
        [body, i] = parseBlock(lines, i, ci);
        step.branches.push(body);
      }
    }
    out.push(step);
  }
  return [out, i];
}

/** Keeps the ids of steps and triggers that stayed where they were, so traces still point at them. */
function keepIds(next: Node, prev: Node | undefined, used: Set<string>) {
  const steps = (a: Node[] | undefined, b: Node[] | undefined) =>
    (a ?? []).forEach((s, i) => {
      const o = b?.[i];
      if (o && o.do === s.do && o.id && !used.has(o.id)) s.id = o.id;
      else {
        let base = s.do === 'command' ? 'do' : s.do;
        let n = base;
        for (let k = 2; used.has(n); k++) n = `${base}_${k}`;
        s.id = n;
      }
      used.add(s.id);
      steps(s.steps, o?.steps);
      steps(s.else, o?.else);
      steps(s.timed_out, o?.timed_out);
      steps(s.reminder?.steps, o?.reminder?.steps);
      steps(s.failed, o?.failed);
      (s.branches ?? []).forEach((br: Node | Node[], j: number) => {
        if (Array.isArray(br)) steps(br, o?.branches?.[j]);
        else steps(br.then, o?.branches?.[j]?.then);
      });
      if (s.trigger) s.trigger.id = o?.trigger?.id ?? 'event';
    });
  steps(next.then, prev?.then);
  steps(next.steps, prev?.steps);
}

/** Reads the text back into a document; the old document gives the ids and anything the text does not show. */
export function parseDoc(src: string, prev: Doc): { doc: Doc } | { error: string } {
  try {
    const raw = src.split(/\r?\n/);
    const lines: Line[] = [];
    let sec = '';
    const secs: Record<string, Line[]> = { head: [] };
    raw.forEach((text, n) => {
      if (!text.trim() || text.trim().startsWith('//')) return;
      const m = /^(when|if|then|steps|set)(\s+|$)/.exec(text);
      let body = text;
      if (m) {
        sec = m[1]!;
        body = ' '.repeat(m[0].length) + text.slice(m[0].length);
        secs[sec] ??= [];
      } else if (/^\S/.test(text)) sec = 'head';
      const ind = body.length - body.trimStart().length;
      const l = { n: n + 1, ind, text: body.trim() };
      (secs[sec || 'head'] ??= []).push(l);
      lines.push(l);
    });
    const head = secs.head!;
    const first = head[0];
    if (!first) fail(t('ed.text_no_head'));
    const hp = new P(lex(first!.text));
    const type = hp.word();
    if (type !== prev.type && !(prev.type === 'recipe' && type === 'rule')) fail(t('ed.text_line', { line: first!.n, message: t('ed.text_type', { type: prev.type }) }));
    const nameTok = hp.next();
    if (nameTok.k !== 'str') fail(t('ed.text_line', { line: first!.n, message: t('ed.text_expected', { what: '"…"', got: nameTok.v }) }));
    const d: Node = { format: 1, type: prev.type, id: prev.id, name: nameTok.v };
    if (prev.type === 'rule') d.enabled = true;
    while (hp.peek.k !== 'end') {
      if (hp.eat('mode')) {
        d.mode = { kind: hp.word() };
        if (hp.peek.k === 'num') d.mode.max = hp.next().n;
      } else if (hp.eat('once')) {
        hp.need('every');
        d.cooldown = hp.duration();
      } else if (hp.eat('not')) {
        hp.need('quiet');
        d.quiet_hours = 'ignore';
      } else if (hp.eat('off')) d.enabled = false;
      else fail(t('ed.text_line', { line: first!.n, message: t('ed.text_unexpected', { what: hp.peek.v }) }));
    }
    for (const l of head.slice(1)) {
      const p = new P(lex(l.text));
      const w = p.word();
      try {
        if (w === 'about') d.description = p.next().v;
        else if (w === 'var' || w === 'param') {
          const v = p.next();
          p.need(':');
          const vr: Node = { name: v.v, type: p.word() };
          if (p.peek.k === 'word' && !p.is('=')) vr.unit = unitId(p.word());
          if (p.eat('=')) vr.initial = p.expr();
          if (p.peek.k === 'str') vr.title = p.next().v;
          ((d[w === 'var' ? 'variables' : 'parameters'] as Node[]) ??= []).push(vr);
        } else fail(t('ed.text_unexpected', { what: w }));
      } catch (e) {
        fail(t('ed.text_line', { line: l.n, message: (e as Error).message }));
      }
    }
    if (prev.type === 'rule') {
      d.when = (secs.when ?? []).map((l) => {
        try {
          const m = /\s+#([a-z0-9_]+)$/.exec(l.text);
          const p = new P(lex(m ? l.text.slice(0, m.index) : l.text));
          const tr = p.trigger();
          p.done();
          return { id: m?.[1] ?? '', ...tr };
        } catch (e) {
          return fail(t('ed.text_line', { line: l.n, message: (e as Error).message }));
        }
      });
      const usedT = new Set<string>();
      d.when.forEach((tr: Node, i: number) => {
        if (!tr.id) tr.id = (prev.when as Node[] | undefined)?.[i]?.id ?? `${tr.kind}_${i + 1}`;
        while (usedT.has(tr.id)) tr.id += '_2';
        usedT.add(tr.id);
      });
      if (secs.if?.length) {
        const src2 = secs.if.map((l) => l.text).join(' ');
        try {
          d.if = exprOf(src2);
        } catch (e) {
          fail(t('ed.text_line', { line: secs.if[0]!.n, message: (e as Error).message }));
        }
      }
      const then = secs.then ?? [];
      d.then = then.length ? parseBlock(then, 0, then[0]!.ind)[0] : [];
      if (prev.recipe) d.recipe = prev.recipe;
    } else if (prev.type === 'routine') {
      const st = secs.steps ?? [];
      d.steps = st.length ? parseBlock(st, 0, st[0]!.ind)[0] : [];
    } else if (prev.type === 'scene') {
      d.settings = (secs.set ?? []).map((l) => {
        try {
          const p = new P(lex(l.text));
          const target = p.target();
          p.need(':');
          const capability = capId(p.word());
          p.need('.');
          const command = p.word();
          const args = p.args();
          p.done();
          return { target, capability, command, ...(args ? { args } : {}) };
        } catch (e) {
          return fail(t('ed.text_line', { line: l.n, message: (e as Error).message }));
        }
      });
    }
    keepIds(d, prev, new Set((d.when as Node[] | undefined)?.map((x) => x.id)));
    return { doc: d as Doc };
  } catch (e) {
    return { error: e instanceof ParseError ? e.message : String(e) };
  }
}

