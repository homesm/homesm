// Checks a description as it is typed: its YAML, then the rule of how a
// value is written (written.ts) on each value's text, then the contract's own
// schema (contracts/schemas/device-description.schema.json, read at build
// time), then what the schema cannot say and the module checks too: the
// catalogue's kinds, capabilities, values, commands, events and features,
// bindings in the description's own protocol, polls, settings and
// arguments that are named but not defined, intervals and transforms. Every
// problem is in plain words with its place. The module checks again when
// the description is tried or saved.
import descriptionSchema from '../../../contracts/schemas/device-description.schema.json';
import commonSchema from '../../../contracts/schemas/common.schema.json';
import type { Capability } from '../api/types';
import { capabilities, kinds } from '../state/system';
import { isoSeconds } from '../text/format';
import { t, type Key } from '../text/t';
import { SENTENCE } from './said';
import { refusal, textPlaces, type Written } from './written';
import { hexOf, parseYaml, YamlError, type Hex, type Json, type JsonObject } from './yaml';

export interface Problem {
  /** The place, as a path into the document (`parts/0/capabilities/1`), or a line. */
  at: string;
  text: string;
}

type Schema = { [key: string]: unknown };

const isObject = (v: unknown): v is JsonObject => !!v && typeof v === 'object' && !Array.isArray(v);
const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
const join = (at: string, k: string | number) => (at ? `${at}/${k}` : String(k));

function resolve(ref: string, base: Schema): [Schema, Schema] {
  const [file, pointer = ''] = ref.split('#');
  let root = base;
  if (file === 'common.schema.json') root = commonSchema as Schema;
  else if (file) return [{}, base];
  let node: unknown = root;
  for (const part of pointer.split('/').filter(Boolean)) node = isObject(node) || Array.isArray(node) ? (node as Record<string, unknown>)[part] : undefined;
  return [isObject(node) ? (node as Schema) : {}, root];
}

const TYPE_WORD: Record<string, Key> = {
  string: 'describe.type.string',
  integer: 'describe.type.integer',
  number: 'describe.type.number',
  boolean: 'describe.type.boolean',
  array: 'describe.type.array',
  object: 'describe.type.object',
  null: 'describe.type.null',
};

function typeOf(v: Json, t: string): boolean {
  switch (t) {
    case 'string':
      return typeof v === 'string';
    case 'integer':
      return typeof v === 'number' && Number.isInteger(v);
    case 'number':
      return typeof v === 'number';
    case 'boolean':
      return typeof v === 'boolean';
    case 'array':
      return Array.isArray(v);
    case 'object':
      return isObject(v);
    case 'null':
      return v === null;
  }
  return false;
}

/** Whether a value has a type the schema (through its references) allows. */
function typeFits(s: Schema, v: Json, base: Schema): boolean {
  for (let i = 0; i < 8 && typeof s.$ref === 'string' && s.type === undefined; i++) [s, base] = resolve(s.$ref, base);
  if (s.type === undefined) return true;
  return ((Array.isArray(s.type) ? s.type : [s.type]) as string[]).some((x) => typeOf(v, x));
}

/** The words for a pattern that is not met: by the place, or by the type it comes from. */
function patternText(at: string, via: string): string {
  if (at === 'id') return t('describe.check.id');
  if (/(^|\/)(id|poll)$/.test(at) || via.endsWith('/id')) return t('describe.check.name');
  if (via.endsWith('/duration')) return t('describe.check.duration');
  if (/\/(port|unit)$/.test(at)) return t('describe.check.number_or_setting');
  if (/pointer$/.test(at)) return t('describe.check.pointer');
  if (/path$/.test(at)) return t('describe.check.path');
  return t('describe.check.pattern');
}

function validate(s: Schema, v: Json, at: string, base: Schema, out: Problem[], via = '') {
  const p = (key: Key, vars?: Record<string, string | number>) => out.push({ at, text: t(key, vars) });
  if (typeof s.$ref === 'string') {
    const [target, root] = resolve(s.$ref, base);
    validate(target, v, at, root, out, s.$ref);
  }
  if (s.type !== undefined) {
    const types = (Array.isArray(s.type) ? s.type : [s.type]) as string[];
    if (!types.some((x) => typeOf(v, x))) {
      // A number or a truth where a text belongs: the rule's fourth sentence, at the value's line when the text is known.
      if (types.includes('string') && (typeof v === 'number' || typeof v === 'boolean')) {
        const line = lines?.get(at);
        out.push({ at: line ? t('describe.line', { line }) : '', text: t(SENTENCE.text, { field: at }) });
      } else p('describe.check.type', { what: types.map((x) => (TYPE_WORD[x] ? t(TYPE_WORD[x]) : x)).join(' / ') });
      return;
    }
  }
  if (s.const !== undefined && !same(v, s.const)) p('describe.check.const', { value: JSON.stringify(s.const) });
  if (Array.isArray(s.enum) && !s.enum.some((e) => same(e, v))) p('describe.check.enum', { options: s.enum.map((e) => String(e)).join(', ') });
  if (typeof v === 'string') {
    if (typeof s.minLength === 'number' && v.length < s.minLength) p(s.minLength === 1 ? 'describe.check.empty' : 'describe.check.min_length', { count: s.minLength });
    if (typeof s.maxLength === 'number' && v.length > s.maxLength) p('describe.check.max_length', { count: s.maxLength });
    if (typeof s.pattern === 'string') {
      let ok = true;
      try {
        ok = new RegExp(s.pattern, 'u').test(v);
      } catch {
        /* a pattern this browser cannot read: the module checks it */
      }
      if (!ok) out.push({ at, text: patternText(at, via) });
    }
  }
  if (typeof v === 'number') {
    const lo = typeof s.minimum === 'number' ? s.minimum : undefined;
    const hi = typeof s.maximum === 'number' ? s.maximum : undefined;
    if ((lo !== undefined && v < lo) || (hi !== undefined && v > hi)) {
      if (lo !== undefined && hi !== undefined) p('describe.check.range', { min: lo, max: hi });
      else if (lo !== undefined) p('describe.check.at_least', { min: lo });
      else p('describe.check.at_most', { max: hi! });
    }
    if (typeof s.exclusiveMinimum === 'number' && v <= s.exclusiveMinimum) p('describe.check.more_than', { min: s.exclusiveMinimum });
  }
  if (Array.isArray(v)) {
    if (typeof s.minItems === 'number' && v.length < s.minItems) p('describe.check.min_items', { count: s.minItems });
    if (typeof s.maxItems === 'number' && v.length > s.maxItems) p('describe.check.max_items', { count: s.maxItems });
    if (s.uniqueItems === true && new Set(v.map((x) => JSON.stringify(x))).size !== v.length) p('describe.check.unique');
    if (isObject(s.items)) v.forEach((x, i) => validate(s.items as Schema, x, join(at, i), base, out));
  }
  if (isObject(v)) {
    const props = isObject(s.properties) ? (s.properties as Record<string, Schema>) : {};
    for (const r of Array.isArray(s.required) ? (s.required as string[]) : []) if (!(r in v)) out.push({ at, text: t('describe.check.required', { name: r }) });
    const known = new Set(Object.keys(props));
    // unevaluatedProperties: also what the schemas in allOf name.
    for (const sub of Array.isArray(s.allOf) ? (s.allOf as Schema[]) : []) {
      const [target] = typeof sub.$ref === 'string' ? resolve(sub.$ref, base) : [sub];
      if (isObject(target.properties)) for (const k of Object.keys(target.properties)) known.add(k);
    }
    const closed = s.additionalProperties === false || s.unevaluatedProperties === false;
    const one = s.maxProperties === 1 && s.minProperties === 1;
    if (one && Object.keys(v).length !== 1) p('describe.check.exactly_one', { names: Object.keys(props).join(', ') });
    else {
      if (typeof s.maxProperties === 'number' && Object.keys(v).length > s.maxProperties) p('describe.check.max_items', { count: s.maxProperties });
      if (typeof s.minProperties === 'number' && Object.keys(v).length < s.minProperties) p('describe.check.min_items', { count: s.minProperties });
    }
    for (const [k, x] of Object.entries(v)) {
      if (props[k]) validate(props[k]!, x, join(at, k), base, out);
      else if (closed && !known.has(k)) out.push({ at: join(at, k), text: t('describe.check.unknown', { name: k }) });
      else if (isObject(s.additionalProperties)) validate(s.additionalProperties as Schema, x, join(at, k), base, out);
    }
  }
  if (Array.isArray(s.allOf)) for (const sub of s.allOf as Schema[]) validate(sub, v, at, base, out, via);
  if (Array.isArray(s.oneOf)) {
    const tries = (s.oneOf as Schema[]).map((sub) => {
      const o: Problem[] = [];
      validate(sub, v, at, base, o, via);
      return { fits: typeFits(sub, v, base), o };
    });
    if (!tries.some((x) => !x.o.length)) {
      // Of the forms for the value's type, the closest says what is wrong.
      const fitting = tries.filter((x) => x.fits);
      if (fitting.length) out.push(...fitting.reduce((a, b) => (b.o.length < a.o.length ? b : a)).o);
      else p('describe.check.one_of');
    }
  }
  if (isObject(s.if)) {
    const o: Problem[] = [];
    validate(s.if as Schema, v, at, base, o);
    if (!o.length && isObject(s.then)) validate(s.then as Schema, v, at, base, out);
  }
  if (isObject(s.not)) {
    const o: Problem[] = [];
    validate(s.not as Schema, v, at, base, o);
    if (!o.length) p('describe.check.not');
  }
}

// ---------------------------------------------------------------- beyond the schema

const PROTOCOLS = ['http', 'mqtt', 'modbus'] as const;
type Protocol = (typeof PROTOCOLS)[number];

/** Header names the header sign-in may not take, in any case, as the module refuses them. */
const REFUSED_HEADERS = ['host', 'content-length', 'content-type', 'connection', 'transfer-encoding', 'te', 'trailer', 'upgrade', 'expect', 'keep-alive', 'accept-encoding', 'user-agent', 'cookie', 'forwarded'];

/** Whether a name may be the header sign-in's: letters, digits and hyphens, 1 to 64, none that says how a request is carried. */
export function headerAllowed(name: string): boolean {
  const lower = name.toLowerCase();
  return /^[A-Za-z0-9-]{1,64}$/.test(name) && !REFUSED_HEADERS.includes(lower) && !lower.startsWith('proxy-') && !lower.startsWith('x-forwarded-');
}

const placeholders = (s: string) =>[...s.matchAll(/\{([a-z][a-z0-9_]{0,31})\}/g)].map((m) => m[1]!);

function argsOf(t: Json, names: string[]) {
  if (Array.isArray(t)) t.forEach((x) => argsOf(x, names));
  else if (isObject(t)) {
    if (typeof t.$arg === 'string') names.push(t.$arg);
    else Object.values(t).forEach((x) => argsOf(x, names));
  }
}

function catalogue(doc: JsonObject, out: Problem[]) {
  const p = (at: string, key: Key, vars?: Record<string, string | number>) => out.push({ at, text: t(key, vars) });
  const protocol = doc.protocol as string;
  if (typeof protocol === 'string' && !PROTOCOLS.includes(protocol as Protocol) && ['zigbee', 'matter'].includes(protocol)) p('protocol', 'describe.check.other_module');
  const proto = protocol as Protocol;
  const caps = capabilities.value;
  const kindList = kinds.value;
  if (kindList.size && typeof doc.kind === 'string' && !kindList.has(doc.kind)) p('kind', 'describe.check.catalogue', { id: doc.kind });
  const settings = isObject(doc.settings) ? doc.settings : {};
  const settingsIn = (at: string, s: unknown) => {
    if (typeof s !== 'string') return;
    for (const n of placeholders(s)) if (!(n in settings)) p(at, 'describe.check.undefined', { name: n });
  };
  const topic = (at: string, s: unknown) => {
    if (typeof s === 'string' && /[+#]/.test(s)) p(at, 'describe.check.wildcard');
  };
  const interval = (at: string, s: unknown) => {
    if (typeof s === 'string' && /^P/.test(s) && isoSeconds(s) < 1) p(at, 'describe.check.interval');
  };
  const conn = isObject(doc.connection) ? doc.connection : {};
  const http = isObject(conn.http) ? conn.http : null;
  if (http) {
    for (const k of ['base', 'user', 'password', 'token', 'key']) settingsIn(`connection/http/${k}`, http[k]);
    if (typeof http.base === 'string') {
      if (!http.base.startsWith('http://') && !http.base.startsWith('https://')) p('connection/http/base', 'describe.check.http');
    }
    // The header sign-in: a header's name the module takes (desc.rs, header_allowed), and a key.
    if (http.auth === 'header') {
      if (typeof http.header !== 'string' || !headerAllowed(http.header)) p('connection/http/header', 'describe.check.header');
      if (typeof http.key !== 'string') p('connection/http', 'describe.check.required', { name: 'key' });
    }
  }
  const modbus = isObject(conn.modbus) ? conn.modbus : null;
  if (modbus) {
    for (const k of ['host', 'port', 'unit']) settingsIn(`connection/modbus/${k}`, modbus[k]);
    if (modbus.transport === 'rtu') p('connection/modbus/transport', 'describe.check.rtu');
    if (modbus.host === undefined && proto === 'modbus') p('connection/modbus', 'describe.check.required', { name: 'host' });
  }
  const mqtt = isObject(conn.mqtt) ? conn.mqtt : null;
  if (mqtt) {
    settingsIn('connection/mqtt/base_topic', mqtt.base_topic);
    topic('connection/mqtt/base_topic', mqtt.base_topic);
    if (isObject(mqtt.availability)) {
      settingsIn('connection/mqtt/availability/topic', mqtt.availability.topic);
      const map = mqtt.availability.map;
      if (!Array.isArray(map) || !map.length || !map.every((e) => isObject(e) && typeof e.value === 'boolean')) p('connection/mqtt/availability', 'describe.check.availability');
    }
  }
  const polls = Array.isArray(doc.polls) ? doc.polls : [];
  const pollIds = new Set<string>();
  polls.forEach((poll, i) => {
    if (!isObject(poll)) return;
    const at = `polls/${i}`;
    if (typeof poll.id === 'string') {
      if (pollIds.has(poll.id)) p(at, 'describe.check.twice', { id: poll.id });
      pollIds.add(poll.id);
    }
    interval(`${at}/every`, poll.every);
    if (proto !== 'http' || !isObject(poll.http)) p(at, 'describe.check.polls');
    else settingsIn(`${at}/http/path`, poll.http.path);
  });
  const parts = Array.isArray(doc.parts) ? doc.parts : [];
  const partIds = new Set<string>();
  parts.forEach((part, i) => {
    if (!isObject(part)) return;
    const pp = `parts/${i}`;
    if (typeof part.id === 'string') {
      if (partIds.has(part.id)) p(pp, 'describe.check.twice', { id: part.id });
      partIds.add(part.id);
    }
    if (kindList.size && typeof part.kind === 'string' && !kindList.has(part.kind)) p(`${pp}/kind`, 'describe.check.catalogue', { id: part.kind });
    const seen = new Set<string>();
    (Array.isArray(part.capabilities) ? part.capabilities : []).forEach((used, j) => {
      if (!isObject(used) || typeof used.capability !== 'string') return;
      const cp = `${pp}/capabilities/${j}`;
      const id = used.capability;
      if (seen.has(id)) p(cp, 'describe.check.cap_twice', { id });
      seen.add(id);
      const cap: Capability | undefined = caps.get(id);
      if (!cap) {
        if (caps.size) p(`${cp}/capability`, 'describe.check.catalogue', { id });
        return;
      }
      for (const f of Array.isArray(used.features) ? used.features : [])
        if (typeof f === 'string' && !cap.features?.some((x) => x.id === f)) p(`${cp}/features`, 'describe.check.no_such', { cap: id, id: f });
      for (const v of Object.keys(isObject(used.limits) ? used.limits : {}))
        if (!cap.values?.some((x) => x.id === v)) p(`${cp}/limits/${v}`, 'describe.check.no_such', { cap: id, id: v });
      interval(`${cp}/reports_every`, used.reports_every);
      for (const [vid, read] of Object.entries(isObject(used.values) ? used.values : {})) {
        const at = `${cp}/values/${vid}`;
        const def = cap.values?.find((x) => x.id === vid);
        if (!def) {
          p(at, 'describe.check.no_such', { cap: id, id: vid });
          continue;
        }
        if (!isObject(read)) continue;
        const [how, b] = Object.entries(read)[0] ?? [];
        if (!how) continue;
        if (how !== proto) {
          p(at, 'describe.check.protocol', { protocol: String(protocol) });
          continue;
        }
        if (!isObject(b)) continue;
        if (how === 'http' && typeof b.poll === 'string' && !pollIds.has(b.poll)) p(`${at}/http/poll`, 'describe.check.undefined', { name: b.poll });
        if (how === 'mqtt') {
          settingsIn(`${at}/mqtt/topic`, b.topic);
          topic(`${at}/mqtt/topic`, b.topic);
        }
        if (how === 'modbus') {
          interval(`${at}/modbus/every`, b.every);
          if ((b.table === 'coil' || b.table === 'discrete_input') && b.type !== 'bool') p(`${at}/modbus`, 'describe.check.bits');
        }
        // The transform must fit the value it feeds.
        const numeric = def.type === 'number' || def.type === 'integer';
        const map = Array.isArray(b.map) ? b.map : [];
        if (b.bit !== undefined && !map.length && def.type !== 'boolean') p(`${at}/${how}`, 'describe.check.conversion', { id: vid });
        if ((b.scale !== undefined || b.offset !== undefined) && !map.length && !numeric) p(`${at}/${how}`, 'describe.check.conversion', { id: vid });
        if (b.mireds === true && def.unit !== 'kelvin') p(`${at}/${how}`, 'describe.check.conversion', { id: vid });
        for (const e of map) {
          if (!isObject(e)) continue;
          const x = e.value;
          const fits =
            def.type === 'boolean'
              ? typeof x === 'boolean'
              : numeric || def.type === 'instant'
                ? typeof x === 'number'
                : def.type === 'enum'
                  ? typeof x === 'string' && (!def.options?.length || def.options.includes(x))
                  : typeof x === 'string';
          if (!fits) p(`${at}/${how}/map`, 'describe.check.conversion', { id: vid });
        }
      }
      for (const [cid, write] of Object.entries(isObject(used.commands) ? used.commands : {})) {
        const at = `${cp}/commands/${cid}`;
        const def = cap.commands?.find((x) => x.id === cid);
        if (!def) {
          p(at, 'describe.check.no_such', { cap: id, id: cid });
          continue;
        }
        if (!isObject(write)) continue;
        const [how, b] = Object.entries(write)[0] ?? [];
        if (!how) continue;
        if (how !== proto) {
          p(at, 'describe.check.protocol', { protocol: String(protocol) });
          continue;
        }
        if (!isObject(b)) continue;
        const args = (def.args ?? []).map((a) => a.id);
        const names: string[] = [];
        argsOf(how === 'http' ? (b.body ?? null) : how === 'mqtt' ? (b.payload ?? null) : (b.value ?? null), names);
        for (const n of names) if (!args.includes(n)) p(at, 'describe.check.no_arg', { name: n });
        if (how === 'http' && typeof b.path === 'string')
          for (const n of placeholders(b.path)) if (!args.includes(n) && !(n in settings)) p(`${at}/http/path`, 'describe.check.undefined', { name: n });
        if (how === 'mqtt') {
          settingsIn(`${at}/mqtt/topic`, b.topic);
          topic(`${at}/mqtt/topic`, b.topic);
        }
        if (how === 'modbus') {
          if (b.table === 'coil' && b.type !== 'bool') p(`${at}/modbus`, 'describe.check.bits');
          if (b.type === 'u64' || b.type === 'f64') p(`${at}/modbus`, 'describe.check.wide');
        }
      }
      for (const [eid, ev] of Object.entries(isObject(used.events) ? used.events : {})) {
        const at = `${cp}/events/${eid}`;
        if (!cap.events?.some((x) => x.id === eid)) {
          p(at, 'describe.check.no_such', { cap: id, id: eid });
          continue;
        }
        if (proto !== 'mqtt' || !isObject(ev) || !isObject(ev.mqtt)) {
          p(at, 'describe.check.events');
          continue;
        }
        settingsIn(`${at}/mqtt/topic`, ev.mqtt.topic);
        topic(`${at}/mqtt/topic`, ev.mqtt.topic);
      }
    });
  });
}

/** Where the schema takes only a text (written.ts), worked out once. */
let places: string[] | null = null;

/** The line of each value of the description being checked, by its place, while `checkText` checks it. */
let lines: Map<string, number> | null = null;

export interface Checked {
  /** The document, when its YAML could be read. */
  doc: Json | undefined;
  problems: Problem[];
  /** Where a whole number is written in hex, as written (yaml.ts, hexOf): the form shows it so and writes it so. */
  hex: Hex;
}

/**
 * Reads and checks a description's text. Every value is first held to the
 * rule of how a value is written, on its text as written, as the module and
 * Share hold it; a value the rule refuses is said at its line with its field
 * and the rule's sentence, and nothing else is checked until the rule holds.
 */
export function checkText(text: string): Checked {
  let doc: Json;
  const values: Written[] = [];
  try {
    doc = parseYaml(text, values);
  } catch (e) {
    if (e instanceof YamlError) return { doc: undefined, problems: [{ at: t('describe.line', { line: e.line }), text: yamlText(e) }], hex: new Map() };
    throw e;
  }
  const refused = values.flatMap((v) => {
    const sentence = refusal(v, (places ??= textPlaces((file) => (file === 'common.schema.json' ? commonSchema : descriptionSchema))));
    return sentence ? [{ at: t('describe.line', { line: v.line }), text: t(SENTENCE[sentence], { field: v.at }) }] : [];
  });
  const hex = hexOf(values);
  if (refused.length) return { doc, problems: refused, hex };
  lines = new Map(values.map((v) => [v.at, v.line]));
  try {
    return { doc, problems: checkDoc(doc), hex };
  } finally {
    lines = null;
  }
}

/** Checks a description that is already read. */
export function checkDoc(doc: Json): Problem[] {
  const out: Problem[] = [];
  validate(descriptionSchema as Schema, doc, '', descriptionSchema as Schema, out);
  if (isObject(doc)) catalogue(doc, out);
  // One problem per place and text.
  const seen = new Set<string>();
  return out.filter((x) => {
    const k = `${x.at}\n${x.text}`;
    if (seen.has(k)) return false;
    seen.add(k);
    return true;
  });
}

const YAML_TEXT: Record<YamlError['problem'], Key> = {
  tab: 'describe.yaml.tab',
  indent: 'describe.yaml.indent',
  quote: 'describe.yaml.quote',
  bracket: 'describe.yaml.bracket',
  colon: 'describe.yaml.colon',
  twice: 'describe.yaml.twice',
  unsupported: 'describe.yaml.unsupported',
  junk: 'describe.yaml.junk',
  top: 'describe.yaml.top',
  property: SENTENCE.property,
};

export function yamlText(e: YamlError): string {
  return t(YAML_TEXT[e.problem], { detail: e.detail, field: e.detail });
}
