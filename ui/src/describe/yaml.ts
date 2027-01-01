// The YAML of device descriptions (docs/contracts/device-descriptions.md),
// read and written by our own small code: block mappings and sequences,
// flow mappings and sequences across lines, plain, single- and double-quoted
// scalars, literal (|) and folded (>) block scalars, explicit keys (? and :),
// a list or a mapping as a key, comments, a byte order mark, directives
// before the document and its end (...). Several documents in one file are
// refused, with their line. Anchors, aliases, tags and merge keys, which a
// description holds none of (written.ts), are written down with their line
// and place for the rule, which refuses each. Each value's text is kept as it
// is written, with its style and its place, for the rule of how a value is
// written, which the check applies before this reader's own reading of a
// value. Scalars follow YAML 1.2's core schema: null, true and false,
// integers (decimal, 0x, 0o), floats; anything else is text.

import { HEX, written as rule, type Written } from './written';

export type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
export type JsonObject = { [key: string]: Json };

/** What is wrong, by kind; the editor says each in the person's language. */
export type YamlProblem = 'tab' | 'indent' | 'quote' | 'bracket' | 'colon' | 'twice' | 'unsupported' | 'junk' | 'top' | 'property';

export class YamlError extends Error {
  constructor(
    public line: number,
    public problem: YamlProblem,
    public detail = '',
  ) {
    super(`line ${line}: ${problem} ${detail}`);
  }
}

interface Line {
  n: number;
  indent: number;
  /** The line after its indentation, comment removed, end trimmed. */
  text: string;
  raw: string;
}

const isSpace = (c: string | undefined) => c === ' ' || c === '\t' || c === undefined;

/** The text before a comment: a # at the start or after a space, outside quotes. */
function stripComment(s: string): string {
  let quote = '';
  for (let i = 0; i < s.length; i++) {
    const c = s[i]!;
    if (quote) {
      if (quote === '"' && c === '\\') i++;
      else if (c === quote) {
        if (quote === "'" && s[i + 1] === "'") i++;
        else quote = '';
      }
      continue;
    }
    if ((c === '"' || c === "'") && (i === 0 || /[\s:\-[{,]/.test(s[i - 1]!))) quote = c;
    else if (c === '#' && (i === 0 || isSpace(s[i - 1]))) return s.slice(0, i).trimEnd();
  }
  return s.trimEnd();
}

/** Where `parseYaml` writes down every value as it is written while it reads, when it was asked to. */
let values: Written[] | null = null;

/**
 * While a key that is a list or a mapping is read: the place of its mapping,
 * where its tags, anchors and aliases are said. Nothing else of it is a
 * value: a key is a name, whatever its form.
 */
let inKey: string | null = null;

/** The place of a value that has a tag or an anchor: the rule says that of it, nothing else. */
let marked: string | null = null;

/** A value as it is written, at its line and place. */
function note(line: number, at: string, raw: string, quoted: boolean) {
  if (inKey !== null) return;
  if (marked !== null) {
    const was = marked;
    marked = null;
    if (was === at) return;
  }
  values?.push({ line, at, raw, quoted });
}

/** A tag, an anchor, an alias or a merge key, at its line and place: the rule refuses each. */
function property(line: number, at: string) {
  values?.push({ line, at: inKey ?? at, raw: '', quoted: false, property: true });
}

/** A tag or an anchor before a value, written down; the rest after it. The value is not looked at by the rule. */
function properties(s: string, line: number, at: string): string {
  let rest = s;
  while (/^[&!]/.test(rest)) {
    property(line, at);
    marked = at;
    rest = rest.replace(/^[&!][^\s,\]}]*\s*/, '');
  }
  return rest;
}

/** A place's path, as the check names places: `parts/0/capabilities`. */
const child = (at: string, k: string | number) => (at ? `${at}/${k}` : String(k));

function plainScalar(s: string, line = 0, at?: string): Json {
  if (line && at !== undefined) note(line, at, s, false);
  if (s === '' || s === '~' || s === 'null' || s === 'Null' || s === 'NULL') return null;
  if (s === 'true' || s === 'True' || s === 'TRUE') return true;
  if (s === 'false' || s === 'False' || s === 'FALSE') return false;
  if (/^[-+]?[0-9]+$/.test(s)) return Number.parseInt(s, 10);
  if (/^0x[0-9a-fA-F]+$/.test(s)) return Number.parseInt(s.slice(2), 16);
  if (/^0o[0-7]+$/.test(s)) return Number.parseInt(s.slice(2), 8);
  if (/^[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?$/.test(s)) return Number.parseFloat(s);
  return s;
}

const ESCAPES: Record<string, string> = { '0': '\0', a: '\x07', b: '\b', t: '\t', '\t': '\t', n: '\n', v: '\v', f: '\f', r: '\r', e: '\x1b', ' ': ' ', '"': '"', '/': '/', '\\': '\\', N: '\x85', _: '\xa0' };

/** A quoted scalar at the start of `s`: its text and the rest after it. */
function quoted(s: string, line: number): [string, string] {
  const q = s[0]!;
  let out = '';
  let i = 1;
  for (; i < s.length; i++) {
    const c = s[i]!;
    if (q === "'" && c === "'") {
      if (s[i + 1] === "'") {
        out += "'";
        i++;
        continue;
      }
      return [out, s.slice(i + 1)];
    }
    if (q === '"' && c === '"') return [out, s.slice(i + 1)];
    if (q === '"' && c === '\\') {
      const e = s[++i];
      if (e === 'x' || e === 'u' || e === 'U') {
        const len = e === 'x' ? 2 : e === 'u' ? 4 : 8;
        const hex = s.slice(i + 1, i + 1 + len);
        if (!/^[0-9a-fA-F]+$/.test(hex) || hex.length !== len) throw new YamlError(line, 'quote', s.slice(i - 1, i + 1 + len));
        out += String.fromCodePoint(Number.parseInt(hex, 16));
        i += len;
      } else if (e !== undefined && e in ESCAPES) out += ESCAPES[e];
      else throw new YamlError(line, 'quote', `\\${e ?? ''}`);
      continue;
    }
    out += c;
  }
  throw new YamlError(line, 'quote');
}

// ---------------------------------------------------------------- flow

class Flow {
  i = 0;
  /**
   * `starts`: where each physical line begins in `s`, with its number, for
   * a collection that runs over several lines.
   */
  constructor(
    private s: string,
    private starts: [number, number][],
  ) {}
  /** The physical line of a place in the text. */
  private line(i = this.i): number {
    let n = this.starts[0]![1];
    for (const [at, line] of this.starts) if (at <= i) n = line;
    return n;
  }
  private ws() {
    while (this.i < this.s.length && /\s/.test(this.s[this.i]!)) this.i++;
  }
  done(): string {
    this.ws();
    return this.s.slice(this.i);
  }
  node(at: string): Json {
    this.ws();
    let c = this.s[this.i];
    while (c === '&' || c === '!') {
      property(this.line(), at);
      marked = at;
      while (this.i < this.s.length && !/[\s,\]}]/.test(this.s[this.i]!)) this.i++;
      this.ws();
      c = this.s[this.i];
    }
    if (c === '*') {
      property(this.line(), at);
      while (this.i < this.s.length && !/[\s,\]}]/.test(this.s[this.i]!)) this.i++;
      return null;
    }
    if (c === '{') return this.map(at);
    if (c === '[') return this.seq(at);
    const line = this.line();
    if (c === '"' || c === "'") {
      const [v, rest] = quoted(this.s.slice(this.i), line);
      this.i = this.s.length - rest.length;
      note(line, at, v, true);
      return v;
    }
    // A plain value never begins with an indicator of YAML's own.
    if (c !== undefined && '@`%|>'.includes(c)) throw new YamlError(line, 'unsupported', c);
    let j = this.i;
    while (j < this.s.length && !',]}'.includes(this.s[j]!) && !(this.s[j] === ':' && isSpace(this.s[j + 1]))) j++;
    const text = this.s.slice(this.i, j).trim();
    this.i = j;
    return plainScalar(text, line, at);
  }
  /** A key, and whether it was written plainly. */
  private key(): [string, boolean] {
    this.ws();
    const c = this.s[this.i];
    if (c === '"' || c === "'") {
      const [v, rest] = quoted(this.s.slice(this.i), this.line());
      this.i = this.s.length - rest.length;
      return [v, false];
    }
    let j = this.i;
    while (j < this.s.length && !',]}'.includes(this.s[j]!) && !(this.s[j] === ':' && (isSpace(this.s[j + 1]) || ',]}'.includes(this.s[j + 1]!)))) j++;
    const k = this.s.slice(this.i, j).trim();
    this.i = j;
    return [k, true];
  }
  private map(at: string): JsonObject {
    this.i++;
    const out: JsonObject = {};
    for (;;) {
      this.ws();
      if (this.s[this.i] === '}') {
        this.i++;
        return out;
      }
      if (this.i >= this.s.length) throw new YamlError(this.line(), 'bracket', '}');
      const line = this.line();
      let [k, plain] = this.key();
      if (plain) {
        // A tag or an anchor on a key, or a merge key: the rule refuses it; the key is a name all the same.
        while (/^[&!*]/.test(k)) {
          property(line, at);
          k = k.replace(/^[&!*]\S*\s*/, '');
        }
        if (k === '<<') property(line, at);
      }
      this.ws();
      let v: Json = null;
      if (this.s[this.i] === ':') {
        this.i++;
        v = this.node(child(at, k));
      } else note(line, child(at, k), '', false);
      if (Object.hasOwn(out, k)) throw new YamlError(line, 'twice', k);
      out[k] = v;
      this.ws();
      if (this.s[this.i] === ',') this.i++;
      else if (this.s[this.i] !== '}') throw new YamlError(this.line(), 'bracket', '}');
    }
  }
  private seq(at: string): Json[] {
    this.i++;
    const out: Json[] = [];
    for (;;) {
      this.ws();
      if (this.s[this.i] === ']') {
        this.i++;
        return out;
      }
      if (this.i >= this.s.length) throw new YamlError(this.line(), 'bracket', ']');
      out.push(this.node(child(at, out.length)));
      this.ws();
      if (this.s[this.i] === ',') this.i++;
      else if (this.s[this.i] !== ']') throw new YamlError(this.line(), 'bracket', ']');
    }
  }
}

// ---------------------------------------------------------------- blocks

class Reader {
  private lines: string[];
  /** The next physical line to read. */
  private i = 0;
  /**
   * The rest of a "- key: value" line, read as a line of its own; its
   * physical line is already behind `i`.
   */
  private virtual: Line | null = null;

  /** Whether the document has ended (`...`): nothing may follow but comments. */
  private ended = false;

  constructor(text: string) {
    this.lines = text.replace(/^﻿/, '').replace(/\r\n?/g, '\n').split('\n');
  }

  private make(k: number): Line {
    const raw = this.lines[k]!;
    const m = /^( *)(\t*)/.exec(raw)!;
    if (m[2] && raw.trim()) throw new YamlError(k + 1, 'tab');
    return { n: k + 1, indent: m[1]!.length, text: stripComment(raw.slice(m[1]!.length)), raw };
  }

  /** The next line that holds something. */
  peek(): Line | null {
    if (this.virtual) return this.virtual;
    while (this.i < this.lines.length) {
      const l = this.make(this.i);
      // Before it, only directives (%YAML) and comments; after its end (...), nothing.
      const before = () => this.lines.slice(0, this.i).some((x) => /^[^%]/.test(stripComment(x).trim()));
      if (l.text && this.ended) throw new YamlError(l.n, 'unsupported', l.text);
      if (l.indent === 0 && l.text === '...') this.ended = true;
      else if (l.indent === 0 && (l.text === '---' || l.text.startsWith('--- '))) {
        if (before()) throw new YamlError(l.n, 'unsupported', l.text);
        // A tag or an anchor of the document itself.
        if (properties(l.text.slice(4).trim(), l.n, '')) throw new YamlError(l.n, 'unsupported', l.text);
        marked = null;
      } else if (l.indent === 0 && l.text.startsWith('%')) {
        if (before()) throw new YamlError(l.n, 'unsupported', l.text);
      } else if (l.text) return l;
      this.i++;
    }
    return null;
  }

  /** Done with the line `peek` gave. */
  next() {
    if (this.virtual) this.virtual = null;
    else this.i++;
  }

  /** The line after the current one, raw, for a value that goes on. */
  private more(): string | null {
    return this.i < this.lines.length ? this.lines[this.i++]! : null;
  }

  private blockScalar(head: string, indent: number, line: number): string {
    const m = /^([|>])([-+]?)([1-9]?)([-+]?)$/.exec(head);
    if (!m) throw new YamlError(line, 'unsupported', head);
    const chomp = m[2] || m[4];
    this.next();
    const body: string[] = [];
    while (this.i < this.lines.length) {
      const raw = this.lines[this.i]!;
      if (raw.trim() && /^ */.exec(raw)![0].length <= indent) break;
      body.push(raw);
      this.i++;
    }
    const first = body.find((l) => l.trim());
    const at = m[3] ? indent + Number(m[3]) : first ? /^ */.exec(first)![0].length : indent + 1;
    const cut = body.map((l) => l.slice(at));
    let text = '';
    if (m[1] === '|') text = cut.join('\n');
    else
      for (const [k, l] of cut.entries()) {
        const prev = cut[k - 1];
        if (k === 0) text = l;
        else if (!l) text += '\n';
        else if (!prev) text += l;
        else if (l.startsWith(' ') || prev.startsWith(' ')) text += `\n${l}`;
        else text += ` ${l}`;
      }
    const content = text.replace(/\n+$/, '');
    if (chomp === '-') return content;
    if (chomp === '+') return `${text}\n`;
    return content ? `${content}\n` : '';
  }

  /** A value written after "key:" or "- " on line `l`. */
  private inline(value: string, l: Line, indent: number, at: string): Json {
    if (value[0] === '*') {
      // An alias: the rule refuses it; it stands for nothing here.
      property(l.n, at);
      this.next();
      return null;
    }
    const rest = properties(value, l.n, at);
    if (!rest) {
      // A tag or an anchor, and the value on the lines below.
      this.next();
      return this.block(indent + 1, at, l.n);
    }
    const c = rest[0];
    // A plain value never begins with an indicator of YAML's own.
    if (c === '@' || c === '`' || c === '%') throw new YamlError(l.n, 'unsupported', rest);
    if (c === '|' || c === '>') {
      const text = this.blockScalar(rest, indent, l.n);
      note(l.n, at, text, true);
      return text;
    }
    if (c === '{' || c === '[') {
      // A flow collection may run over several lines, until it closes.
      this.next();
      let text = rest;
      // Where each physical line begins in the text, so that a value is said at its own line.
      const starts: [number, number][] = [[0, l.n]];
      const count = values?.length ?? 0;
      for (;;) {
        try {
          const f = new Flow(text, starts);
          const v = f.node(at);
          const after = f.done();
          if (after) throw new YamlError(l.n, 'junk', after);
          return v;
        } catch (e) {
          if (!(e instanceof YamlError) || e.problem !== 'bracket') throw e;
          const raw = this.more();
          if (raw === null) throw e;
          // What was written down of the collection is written down again with the next line.
          values?.splice(count);
          marked = null;
          starts.push([text.length + 1, this.i]);
          text += ` ${stripComment(raw.trim())}`;
        }
      }
    }
    if (c === '"' || c === "'") {
      // A quoted text may run over several lines; each break is a space.
      this.next();
      let text = rest;
      for (;;) {
        try {
          const [v, after] = quoted(text, l.n);
          const left = stripComment(after).trim();
          if (left) throw new YamlError(l.n, 'junk', left);
          note(l.n, at, v, true);
          return v;
        } catch (e) {
          if (!(e instanceof YamlError) || e.problem !== 'quote' || e.detail) throw e;
          const raw = this.more();
          if (raw === null) throw e;
          text += ` ${raw.trim()}`;
        }
      }
    }
    // A plain text, continued on lines indented further. A colon and a space in it would make it a key.
    if (/:(\s|$)/.test(rest)) throw new YamlError(l.n, 'unsupported', rest);
    let text = rest;
    this.next();
    for (;;) {
      const more = this.peek();
      if (!more || more.indent <= indent) break;
      if (more.text === '-' || more.text.startsWith('- ') || keyOf(more.text)) throw new YamlError(more.n, 'indent');
      text += ` ${more.text}`;
      this.next();
    }
    return plainScalar(text, l.n, at);
  }

  /** The node that starts on the next line, indented at least `min`; nothing there is an empty value at `line`. */
  block(min: number, at: string, line: number): Json {
    const l = this.peek();
    if (!l || l.indent < min) {
      note(line, at, '', false);
      return null;
    }
    if (isDash(l.text)) return this.seq(l.indent, at);
    if (!entry(l.text)) return this.inline(l.text, l, l.indent - 1, at);
    return this.map(l.indent, at);
  }

  private seq(indent: number, at: string): Json[] {
    const out: Json[] = [];
    for (;;) {
      const l = this.peek();
      if (!l || l.indent < indent) return out;
      if (l.indent > indent) throw new YamlError(l.n, 'indent');
      if (!isDash(l.text)) return out;
      const rest = l.text.slice(1).trimStart();
      const column = l.indent + (l.text.length - rest.length);
      const item = child(at, out.length);
      if (!rest) {
        this.next();
        out.push(this.block(indent + 1, item, l.n));
      } else if (isDash(rest) || entry(rest)) {
        // "- key: value": a mapping (or a sequence) that starts on this line.
        this.next();
        this.virtual = { n: l.n, indent: column, text: rest, raw: l.raw };
        out.push(this.block(column, item, l.n));
      } else out.push(this.inline(rest, l, indent, item));
    }
  }

  /**
   * A key that is a list or a mapping, from `rest` on line `l` or on the
   * lines below: read as a name, so that only its tags, anchors and aliases
   * are written down, at the mapping's place `at`.
   */
  private wholeKey(rest: string, l: Line, indent: number, at: string) {
    const was = inKey;
    inKey = at;
    try {
      if (rest) {
        this.virtual = { n: l.n, indent: l.indent + (l.text.length - rest.length), text: rest, raw: l.raw };
        this.block(this.virtual.indent, at, l.n);
      } else {
        const n = this.peek();
        if (n && n.indent > indent) this.block(indent + 1, at, l.n);
      }
    } finally {
      inKey = was;
      marked = null;
    }
  }

  /** The value of a key on line `l`, written after it (`rest`) or on the lines below. */
  private valueOf(rest: string, l: Line, indent: number, place: string): Json {
    if (rest) return this.inline(rest, l, indent, place);
    this.next();
    const n = this.peek();
    if (n && n.indent > indent) return this.block(indent + 1, place, l.n);
    if (n && n.indent === indent && isDash(n.text)) return this.seq(indent, place);
    note(l.n, place, '', false);
    return null;
  }

  private map(indent: number, at: string): JsonObject {
    const out: JsonObject = {};
    for (;;) {
      const l = this.peek();
      if (!l || l.indent < indent) return out;
      if (l.indent > indent) throw new YamlError(l.n, 'indent');
      if (isDash(l.text)) return out;
      const e = entry(l.text);
      if (!e) throw new YamlError(l.n, 'colon', l.text);
      // A tag or an anchor on a key: the rule refuses it; the key is a name all the same.
      for (let i = 0; i < e.props; i++) property(l.n, at);
      let key = e.key;
      let place = child(at, key);
      if (e.explicit) {
        // "? key", and its value on a line of its own, ": value".
        this.next();
        let k = e.rest;
        const single = k && !entry(k) && !/^[[{]/.test(k) && !isDash(k);
        if (single) {
          while (/^[&!*]/.test(k)) {
            property(l.n, at);
            k = k.replace(/^[&!*]\S*\s*/, '');
          }
          key = k[0] === '"' || k[0] === "'" ? quoted(k, l.n)[0] : k;
          if (k === '<<') property(l.n, at);
          place = child(at, key);
        } else {
          this.wholeKey(k, l, indent, at);
          key = k || '?';
          place = at;
        }
        if (Object.hasOwn(out, key)) throw new YamlError(l.n, 'twice', key);
        const n = this.peek();
        if (n && n.indent === indent && (n.text === ':' || n.text.startsWith(': '))) out[key] = this.valueOf(n.text.slice(1).trimStart(), n, indent, place);
        else {
          note(l.n, place, '', false);
          out[key] = null;
        }
        continue;
      }
      if (e.whole) {
        // A list or a mapping as the key: its value is said at the mapping's place.
        const was = inKey;
        inKey = at;
        try {
          new Flow(key, [[0, l.n]]).node(at);
        } finally {
          inKey = was;
          marked = null;
        }
        place = at;
      } else if (key === '<<' && e.plain) property(l.n, at);
      if (Object.hasOwn(out, key)) throw new YamlError(l.n, 'twice', key);
      out[key] = this.valueOf(e.rest, l, indent, place);
    }
  }
}

const isDash = (text: string) => text === '-' || text.startsWith('- ');

/** A list or a mapping in flow at the start of a line, followed by a colon: the key as written and the rest. */
function flowKey(text: string): { key: string; rest: string } | null {
  if (!/^[[{]/.test(text)) return null;
  const was = values;
  const wasMarked = marked;
  values = null;
  try {
    const f = new Flow(text, [[0, 0]]);
    f.node('');
    const after = f.done();
    const m = /^:(?:\s+|$)([\s\S]*)$/.exec(after);
    return m ? { key: text.slice(0, text.length - after.length).trim(), rest: m[1]!.trim() } : null;
  } catch {
    return null;
  } finally {
    values = was;
    marked = wasMarked;
  }
}

/**
 * A line that holds a key of a mapping: "key: rest", "? key", or a list or a
 * mapping in flow followed by a colon, after any tag or anchor (`props` of
 * them). `plain`: the key is written without quotes.
 */
function entry(text: string): { key: string; rest: string; props: number; plain: boolean; explicit?: true; whole?: true } | null {
  if (text === '?' || text.startsWith('? ')) return { key: '', rest: text.slice(1).trimStart(), props: 0, plain: true, explicit: true };
  let rest = text;
  let props = 0;
  while (/^[&!]\S*\s+\S/.test(rest)) {
    rest = rest.replace(/^[&!]\S*\s+/, '');
    props++;
  }
  const f = flowKey(rest);
  if (f) return { ...f, props, plain: true, whole: true };
  const k = keyOf(rest);
  return k ? { ...k, props, plain: rest[0] !== '"' && rest[0] !== "'" } : null;
}

/** "key: rest" or "key:" at the start of a line: the key and the rest. */
function keyOf(text: string): { key: string; rest: string } | null {
  if (text[0] === '"' || text[0] === "'") {
    try {
      const [key, after] = quoted(text, 0);
      const m = /^\s*:(?:\s+|$)([\s\S]*)$/.exec(after);
      return m ? { key, rest: m[1]!.trim() } : null;
    } catch {
      return null;
    }
  }
  if (/^[[{|>&*!]/.test(text)) return null;
  const at = text.search(/:(\s|$)/);
  if (at <= 0) return null;
  return { key: text.slice(0, at).trim(), rest: text.slice(at + 1).trim() };
}

/**
 * Reads a description's YAML into JSON. Throws `YamlError` with the line.
 * `written`, when given, gets every value as it is written, in the order read.
 */
export function parseYaml(text: string, written?: Written[]): Json {
  values = written ?? null;
  inKey = null;
  marked = null;
  try {
    return read(text);
  } finally {
    values = null;
    inKey = null;
    marked = null;
  }
}

function read(text: string): Json {
  const r = new Reader(text);
  const first = r.peek();
  if (!first) return null;
  if (first.indent > 0) throw new YamlError(first.n, 'indent');
  const v = r.block(0, '', first.n);
  const left = r.peek();
  if (left) throw new YamlError(left.n, left.indent > 0 ? 'indent' : 'top');
  return v;
}

// ---------------------------------------------------------------- writing

/** A text as a plain scalar when the rule of how a value is written takes it as that text, else in double quotes. */
function text(s: string): string {
  const plain = s === s.trim() && rule(s, false) === 'text' && typeof plainScalar(s) === 'string' && /^[A-Za-z_/$(][^:#,[\]{}"'\n\t\\]*$/.test(s);
  return plain ? s : JSON.stringify(s);
}

/** A number in plain decimal, as the rule takes one: never with an exponent. */
function number(v: number): string {
  const s = String(v);
  const m = /^(-?)([0-9])(?:\.([0-9]+))?e([-+][0-9]+)$/i.exec(s);
  if (!m) return s;
  // The digits as JavaScript gives them, with the point moved by the exponent.
  const [, sign, lead, part = '', exponent] = m;
  const digits = lead! + part;
  const point = 1 + Number(exponent);
  if (point <= 0) return `${sign}0.${'0'.repeat(-point)}${digits}`;
  if (point >= digits.length) return `${sign}${digits}${'0'.repeat(point - digits.length)}`;
  return `${sign}${digits.slice(0, point)}.${digits.slice(point)}`;
}

/**
 * Where a whole number was written in hex: its text as written, by its place (as the check names places,
 * `parts/0/...`). The form shows such a number as it was written, and the writer keeps the author's form.
 */
export type Hex = Map<string, string>;

/** The numbers of a file written in hex, from the values `parseYaml` wrote down. */
export const hexOf = (values: Written[]): Hex => new Map(values.filter((v) => !v.quoted && !v.property && HEX.test(v.raw)).map((v) => [v.at, v.raw]));

/**
 * The author's hex forms held by the mapping or the list each value stands in, so that a form's edit that removes
 * or moves an item of a list (a part, a capability, a map entry) moves them with it (`heldHex`, then `hexIn`).
 */
export type HexHeld = WeakMap<object, Map<string, string>>;

/** Each place's hex form, given to the mapping or the list that holds its value in `root`. */
export function heldHex(root: Json, hex: Hex): HexHeld {
  const held: HexHeld = new WeakMap();
  for (const [at, raw] of hex) {
    const keys = at.split('/');
    const last = keys.pop()!;
    let holder: Json | undefined = root;
    for (const k of keys) holder = holder && typeof holder === 'object' ? (holder as Record<string, Json>)[k] : undefined;
    if (!holder || typeof holder !== 'object') continue;
    const of = held.get(holder) ?? new Map<string, string>();
    of.set(last, raw);
    held.set(holder, of);
  }
  return held;
}

/** The places of `root` written in hex: those whose mapping or list still holds the author's form. */
export function hexIn(root: Json, held: HexHeld): Hex {
  const out: Hex = new Map();
  const visit = (v: Json, at: string) => {
    if (!v || typeof v !== 'object') return;
    const of = held.get(v);
    const entries: [string, Json][] = Array.isArray(v) ? v.map((x, i) => [String(i), x]) : Object.entries(v);
    for (const [k, x] of entries) {
      const raw = of?.get(k);
      if (raw !== undefined && typeof x === 'number') out.set(child(at, k), raw);
      visit(x, child(at, k));
    }
  };
  visit(root, '');
  return out;
}

/** A number as the author wrote it at a place: in hex there, with as many digits at least, in the same case. */
export function inHex(v: number, raw: string | undefined): string | null {
  if (raw === undefined || !HEX.test(raw) || !Number.isInteger(v) || v < 0 || v > 0xffffffff) return null;
  if (Number.parseInt(raw.slice(2), 16) === v) return raw;
  const digits = v.toString(16).padStart(raw.length - 2, '0');
  return `0x${/[A-F]/.test(raw) ? digits.toUpperCase() : digits}`;
}

function scalar(v: Json, at = '', hex?: Hex): string {
  if (v === null) return '';
  if (typeof v === 'string') return text(v);
  if (typeof v === 'number') return Number.isFinite(v) ? (inHex(v, hex?.get(at)) ?? number(v)) : '""';
  return String(v);
}

const isObject = (v: Json): v is JsonObject => !!v && typeof v === 'object' && !Array.isArray(v);

function depth(v: Json): number {
  if (Array.isArray(v)) return 1 + Math.max(0, ...v.map(depth));
  if (isObject(v)) return 1 + Math.max(0, ...Object.values(v).map(depth));
  return 0;
}

function flow(v: Json, at = '', hex?: Hex): string {
  if (Array.isArray(v)) return `[${v.map((x, i) => flow(x, child(at, i), hex)).join(', ')}]`;
  if (isObject(v)) return `{${Object.entries(v).map(([k, x]) => `${text(k)}: ${flow(x, child(at, k), hex)}`).join(', ')}}`;
  return scalar(v, at, hex);
}

const WIDTH = 100;

/** Whether a collection is written on one line: small, shallow and short. */
function inFlow(v: Json, used: number, top: boolean): boolean {
  if (!Array.isArray(v) && !isObject(v)) return false;
  const empty = Array.isArray(v) ? !v.length : !Object.keys(v).length;
  if (empty) return true;
  if (top && depth(v) > 1) return false;
  return depth(v) <= 2 && used + flow(v).length <= WIDTH;
}

function lines(v: Json, indent: number, out: string[], at = '', hex?: Hex) {
  const pad = ' '.repeat(indent);
  if (Array.isArray(v)) {
    for (const [i, item] of v.entries()) {
      const place = child(at, i);
      if (isObject(item) && !inFlow(item, indent + 2, false)) {
        const inner: string[] = [];
        lines(item, indent + 2, inner, place, hex);
        out.push(`${pad}- ${inner[0]!.trimStart()}`, ...inner.slice(1));
      } else if (Array.isArray(item) && !inFlow(item, indent + 2, false)) {
        out.push(`${pad}-`);
        lines(item, indent + 2, out, place, hex);
      } else out.push(`${pad}- ${inFlow(item, indent + 2, false) ? flow(item, place, hex) : scalar(item, place, hex)}`.trimEnd());
    }
    return;
  }
  if (isObject(v)) {
    for (const [k, x] of Object.entries(v)) {
      const head = `${pad}${text(k)}:`;
      const place = child(at, k);
      if (typeof x === 'string' && x.includes('\n')) {
        out.push(`${head} |${x.endsWith('\n') ? '' : '-'}`);
        for (const l of x.replace(/\n$/, '').split('\n')) out.push(l ? `${pad}  ${l}` : '');
      } else if (Array.isArray(x) || isObject(x)) {
        if (inFlow(x, head.length + 1, indent === 0)) out.push(`${head} ${flow(x, place, hex)}`);
        else {
          out.push(head);
          lines(x, indent + 2, out, place, hex);
        }
      } else out.push(`${head} ${scalar(x, place, hex)}`.trimEnd());
    }
    return;
  }
  out.push(pad + scalar(v, at, hex));
}

/**
 * Writes JSON as YAML in the style of the contract's examples. `hex`: where the author wrote a whole number in
 * hex (hexOf); a number at such a place is written in hex again.
 */
export function printYaml(v: Json, hex?: Hex): string {
  const out: string[] = [];
  lines(v, 0, out, '', hex);
  return out.join('\n') + '\n';
}
