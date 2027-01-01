// How a value is written (docs/contracts/device-descriptions.md, "How a
// value is written"): one rule by a value's letters, the same as the
// module's and Share's (crates/homesm-described, written.rs) and the
// marketplace's check, held to them by the shared cases
// (contracts/share-cases/). The editor applies it to the text of each value
// as yaml.ts keeps it, before the reader's own reading of the value.

/** What a value is, by how it is written. */
export type Kind = 'text' | 'number' | 'truth' | 'empty';

/**
 * What is said of a value the rule refuses: a text that needs quotes, a number not in plain digits or hex, a tag, an
 * anchor, an alias or a merge key, and, where only a text belongs (which the schema finds), any other value.
 */
export type Sentence = 'quotes' | 'digits' | 'property' | 'text';

/** The words that are no text without quotes, in any case. */
const RESERVED = new Set(['true', 'false', 'yes', 'no', 'on', 'off', 'y', 'n', 'null']);

/** A number in plain decimal: an optional -, digits with no leading zero (a lone 0 is one), optionally . and digits. */
const PLAIN_DECIMAL = /^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?$/;

/** A whole number in hex: 0x and one to eight hex digits, in either case, with nothing before it. */
export const HEX = /^0x[0-9a-fA-F]{1,8}$/;

/**
 * A number in another form: with +, an exponent or _, in hex otherwise than HEX takes (0X, a sign, _, more than
 * eight digits), octal or binary, with a leading zero or . first, or .inf and .nan.
 */
const OTHER_NUMBER = /^(?:[-+]?(?:0[xX][0-9a-fA-F_]+|0o[0-7_]+|0b[01_]+|(?:[0-9][0-9_]*(?:\.[0-9_]*)?|\.[0-9][0-9_]*)(?:[eE][-+]?[0-9]+)?|\.(?:inf|Inf|INF))|\.(?:nan|NaN|NAN))$/;

/** The rule for one value: what it is, or what is said of it. `quoted`: in quotes or written as a block. */
export function written(raw: string, quoted: boolean): Kind | 'quotes' | 'digits' {
  if (quoted) return 'text';
  if (raw === '') return 'empty';
  if (PLAIN_DECIMAL.test(raw) || HEX.test(raw)) return 'number';
  if (raw === 'true' || raw === 'false') return 'truth';
  if (/^[0-9+\-.~]/.test(raw)) return OTHER_NUMBER.test(raw) ? 'digits' : 'quotes';
  if (RESERVED.has(raw.toLowerCase())) return 'quotes';
  return 'text';
}

/** Whether a place is in a payload or a body, where a value may be empty. */
export const inPayload = (at: string) => at.split('/').some((step) => step === 'payload' || step === 'body');

/**
 * A value of the file as it is written: its text, whether in quotes or a block, its line and its place; or,
 * with `property`, a tag, an anchor, an alias or a merge key at its line and place.
 */
export interface Written {
  line: number;
  at: string;
  raw: string;
  quoted: boolean;
  property?: boolean;
}

/**
 * What the rule says of one value of the file, or nothing when it takes it. `places`: see textPlaces. Where only a
 * text may stand, every value the rule refuses but for a property, and every number or truth, gets one sentence.
 */
export function refusal(v: Written, places: string[] = []): Sentence | null {
  if (v.property) return 'property';
  const kind = written(v.raw, v.quoted);
  const onlyText = textOnly(places, v.at ? `/${v.at}` : '');
  if (kind === 'quotes' || kind === 'digits') return onlyText ? 'text' : kind;
  if (kind === 'empty' && !inPayload(v.at)) return onlyText ? 'text' : 'quotes';
  if ((kind === 'number' || kind === 'truth') && onlyText) return 'text';
  return null;
}

// ---------------------------------------------------------------- where a text belongs

type Node = { [key: string]: unknown };
const isNode = (v: unknown): v is Node => !!v && typeof v === 'object' && !Array.isArray(v);
const typeOf = (v: unknown) => (v === null ? 'null' : Array.isArray(v) ? 'array' : typeof v === 'number' ? 'number' : typeof v === 'boolean' ? 'boolean' : typeof v === 'string' ? 'string' : 'object');

/**
 * The places where a description's schema takes only a text, outside a payload or a body: JSON pointers with `#`
 * for any item of a list and `*` for any name, sorted. `load(file)` gives a schema file by its name. The module
 * holds the same list (written.rs, TEXT_PLACES), and the marketplace's check derives it alike.
 */
export function textPlaces(load: (file: string) => unknown, file = 'device-description.schema.json'): string[] {
  const resolve = (ref: string, from: string): [unknown, string] => {
    const [f, fragment = ''] = ref.split('#');
    const name = f || from;
    let node: unknown = load(name);
    for (const step of fragment.split('/').filter(Boolean)) node = isNode(node) ? node[step] : undefined;
    return [node, name];
  };
  const types = (node: unknown, from: string, seen: string[]): Set<string> | null => {
    if (!isNode(node)) return null;
    let t: Set<string> | null = null;
    const and = (s: Set<string> | null) => {
      if (s !== null) t = t === null ? s : new Set([...t].filter((x) => s.has(x)));
    };
    if (typeof node.$ref === 'string' && !seen.includes(node.$ref)) {
      const [target, name] = resolve(node.$ref, from);
      and(types(target, name, [...seen, node.$ref]));
    }
    if (node.type !== undefined) and(new Set(([] as unknown[]).concat(node.type).map((x) => (x === 'integer' ? 'number' : String(x)))));
    if (Array.isArray(node.enum)) and(new Set(node.enum.map(typeOf)));
    if ('const' in node) and(new Set([typeOf(node.const)]));
    for (const k of ['oneOf', 'anyOf']) {
      const alts = node[k];
      if (!Array.isArray(alts)) continue;
      const all = alts.map((x) => types(x, from, seen));
      if (!all.includes(null)) and(new Set(all.flatMap((x) => [...x!])));
    }
    for (const x of Array.isArray(node.allOf) ? node.allOf : []) and(types(x, from, seen));
    return t;
  };
  const places = new Map<string, Set<string> | null>();
  const walk = (node: unknown, at: string, from: string, seen: string[]) => {
    if (!isNode(node)) return;
    if (typeof node.$ref === 'string' && !seen.includes(node.$ref)) {
      const [target, name] = resolve(node.$ref, from);
      walk(target, at, name, [...seen, node.$ref]);
    }
    const add = (child: unknown, step: string) => {
      if (step === 'payload' || step === 'body') return;
      const place = `${at}/${step}`;
      const t = types(child, from, seen);
      const before = places.get(place);
      places.set(place, before === undefined ? t : before === null || t === null ? null : new Set([...before, ...t]));
      walk(child, place, from, seen);
    };
    for (const [k, v] of Object.entries(isNode(node.properties) ? node.properties : {})) add(v, k);
    for (const v of Object.values(isNode(node.patternProperties) ? node.patternProperties : {})) add(v, '*');
    if (isNode(node.additionalProperties)) add(node.additionalProperties, '*');
    if (isNode(node.items)) add(node.items, '#');
    for (const k of ['oneOf', 'anyOf', 'allOf']) for (const x of Array.isArray(node[k]) ? (node[k] as unknown[]) : []) walk(x, at, from, seen);
    for (const k of ['if', 'then', 'else']) if (isNode(node[k])) walk(node[k], at, from, seen);
  };
  walk(load(file), '', file, []);
  return [...places].filter(([, t]) => t && t.size === 1 && t.has('string')).map(([at]) => at).sort();
}

/** Whether the schema takes only a text at a place (a JSON pointer): one of `places`, or an argument (`$arg`) named in a payload or a body. */
export function textOnly(places: string[], at: string): boolean {
  if (inPayload(at)) return at.split('/').at(-1) === '$arg';
  const steps = at.split('/');
  return places.some((pattern) => {
    const wanted = pattern.split('/');
    return wanted.length === steps.length && wanted.every((w, i) => w === steps[i] || w === '*' || (w === '#' && /^[0-9]+$/.test(steps[i]!)));
  });
}
