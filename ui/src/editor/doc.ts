// The documents the editor builds (docs/contracts/rules.md, rule.schema.json).
// The generated API types cannot carry the fields a trigger or a step has per
// `kind` and `do`, so the shapes are written out here, loosely: the editor
// changes a document in place by path, and the core checks it.
import type { components } from '../api/schema';

type S = components['schemas'];
export type Expr = S['expr'];
export type Target = S['target'];
export type ValueRef = S['value_ref'];
export type Mode = S['mode'];
export type Variable = S['variable'];

/* eslint-disable @typescript-eslint/no-explicit-any */
/** A node of a document: triggers, steps and their fields vary by kind. */
export type Node = { [k: string]: any };

export type TriggerKind = 'value_changes' | 'becomes_true' | 'event' | 'time' | 'sun' | 'presence' | 'system' | 'webhook' | 'best_hours' | 'home_mode' | 'message';
export type StepDo =
  | 'command'
  | 'delay'
  | 'wait_until'
  | 'wait_for'
  | 'if'
  | 'repeat'
  | 'parallel'
  | 'set'
  | 'run_routine'
  | 'apply_scene'
  | 'notify'
  | 'say'
  | 'stop'
  | 'snapshot'
  | 'restore'
  | 'presence' | 'switch_rule' | 'stop_runs' | 'set_home_mode'
  | 'send_message';

export interface Doc extends Node {
  format: 1;
  type: 'rule' | 'routine' | 'scene' | 'recipe';
  id: string;
  name: string;
}

export type Path = (string | number)[];

/** A JSON Pointer for a path: /then/2/args/level. */
export const pointer = (p: Path) => p.map((x) => '/' + String(x).replace(/~/g, '~0').replace(/\//g, '~1')).join('');

export function get(root: unknown, p: Path): any {
  let cur: any = root;
  for (const k of p) cur = cur?.[k];
  return cur;
}

/** A copy of the document with one place changed; `undefined` removes a field. */
export function set<T>(root: T, p: Path, value: unknown): T {
  if (!p.length) return value as T;
  const [k, ...rest] = p;
  const cur: any = root;
  const copy: any = Array.isArray(cur) ? [...cur] : { ...(cur ?? {}) };
  const next = set(cur?.[k as never], rest, value);
  if (next === undefined && !Array.isArray(copy)) delete copy[k as string];
  else copy[k as never] = next;
  return copy;
}

/** A copy with an item removed from the list at `p`. */
export function removeAt<T>(root: T, p: Path, i: number): T {
  const list = [...(get(root, p) ?? [])];
  list.splice(i, 1);
  return set(root, p, list);
}

export function insertAt<T>(root: T, p: Path, i: number, item: unknown): T {
  const list = [...(get(root, p) ?? [])];
  list.splice(i, 0, item);
  return set(root, p, list);
}

export function moveIn<T>(root: T, p: Path, from: number, to: number): T {
  const list = [...(get(root, p) ?? [])];
  if (to < 0 || to >= list.length) return root;
  const [x] = list.splice(from, 1);
  list.splice(to, 0, x);
  return set(root, p, list);
}

/**
 * A text part holds at most 500 characters (rule.schema.json, `text_parts`),
 * while a message may be 4,000: a longer run of text is written as several
 * text parts in a row, which read as one.
 */
export const TEXT_PART_CHARS = 500;
export function textPieces(s: string): Node[] {
  const cs = [...s];
  if (cs.length <= TEXT_PART_CHARS) return [{ text: s }];
  const out: Node[] = [];
  for (let i = 0; i < cs.length; i += TEXT_PART_CHARS) out.push({ text: cs.slice(i, i + TEXT_PART_CHARS).join('') });
  return out;
}

/** An empty slot the person has still to fill. The core reports one as `blank_left`. */
export const EMPTY = { blank: 'fill_in' } as const;
export const isEmpty = (x: unknown) => !x || (typeof x === 'object' && (x as Node).blank === EMPTY.blank);
/** Whether a node is a recipe's blank (a named one, not an empty slot). */
export const isBlank = (x: unknown): x is { blank: string } => !!x && typeof x === 'object' && typeof (x as Node).blank === 'string' && (x as Node).blank !== EMPTY.blank;

/** Every empty slot in a document, as paths. */
export function emptySlots(doc: unknown): Path[] {
  const out: Path[] = [];
  const walk = (x: unknown, p: Path) => {
    if (Array.isArray(x)) x.forEach((v, i) => walk(v, [...p, i]));
    else if (x && typeof x === 'object') {
      if ((x as Node).blank === EMPTY.blank) out.push(p);
      else for (const [k, v] of Object.entries(x)) walk(v, [...p, k]);
    } else if (x === '' && typeof p[p.length - 1] === 'string' && ['capability', 'command', 'event', 'at', 'routine', 'scene', 'variable', 'into', 'from', 'person'].includes(p[p.length - 1] as string)) out.push(p);
  };
  walk(doc, []);
  return out;
}

/** A short id unique among the ids used in the document. */
export function newId(doc: unknown, base: string): string {
  const used = new Set<string>();
  const walk = (x: unknown) => {
    if (Array.isArray(x)) x.forEach(walk);
    else if (x && typeof x === 'object') {
      const id = (x as Node).id;
      if (typeof id === 'string') used.add(id);
      Object.values(x).forEach(walk);
    }
  };
  walk(doc);
  const b = base.replace(/[^a-z0-9_]/g, '_').slice(0, 24) || 'step';
  if (!used.has(b)) return b;
  for (let i = 2; ; i++) if (!used.has(`${b}_${i}`)) return `${b}_${i}`;
}

/** An id for a document from its name: "Hall light at night" → hall_light_at_night. */
export function slug(name: string, taken: Set<string>): string {
  let base = name
    .normalize('NFKD')
    .replace(/[̀-ͯ]/g, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '')
    .slice(0, 48);
  if (!/^[a-z]/.test(base)) base = `r_${base}`.replace(/_+$/, '');
  if (base.length < 2) base = 'rule';
  if (!taken.has(base)) return base;
  for (let i = 2; ; i++) if (!taken.has(`${base}_${i}`)) return `${base}_${i}`;
}

/** Gives every step and trigger without an id one, so traces can name them. */
export function fillIds<T>(doc: T): T {
  const d = structuredClone(doc) as any;
  const walkSteps = (list: any[] | undefined) => {
    for (const s of list ?? []) {
      if (!s.id) s.id = newId(d, s.do ?? 'step');
      walkSteps(s.steps);
      walkSteps(s.else);
      walkSteps(s.timed_out);
      walkSteps(s.reminder?.steps);
      walkSteps(s.failed);
      for (const b of s.branches ?? []) walkSteps(Array.isArray(b) ? b : b.then);
      if (s.trigger && !s.trigger.id) s.trigger.id = newId(d, s.trigger.kind ?? 'trigger');
    }
  };
  for (const tr of d.when ?? []) if (!tr.id) tr.id = newId(d, tr.kind ?? 'trigger');
  walkSteps(d.then);
  walkSteps(d.steps);
  // Frames keep only steps that are still there; a frame left empty goes.
  if (Array.isArray(d.frames)) {
    const ids = new Set<string>();
    const all = (list: any[] | undefined) => {
      for (const s of list ?? []) {
        if (s.id) ids.add(s.id);
        all(s.steps);
        all(s.else);
        all(s.timed_out);
        all(s.reminder?.steps);
        all(s.failed);
        for (const b of s.branches ?? []) all(Array.isArray(b) ? b : b.then);
      }
    };
    all(d.then);
    all(d.steps);
    d.frames = d.frames.map((f: any) => ({ ...f, steps: (f.steps ?? []).filter((x: string) => ids.has(x)) })).filter((f: any) => f.steps.length);
    if (!d.frames.length) delete d.frames;
  }
  return d;
}

export function emptyDoc(type: Doc['type'], name: string): Doc {
  if (type === 'routine') return { format: 1, type, id: '', name, mode: { kind: 'restart' }, steps: [] };
  if (type === 'scene') return { format: 1, type, id: '', name, settings: [] };
  return { format: 1, type: 'rule', id: '', name, enabled: true, when: [], then: [] };
}
