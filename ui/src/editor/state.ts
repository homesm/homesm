// The document being edited, and everything about it: the level shown, the
// problems the core found, the steps back for "undo", the routines and scenes
// a step may name, and the answers to a recipe's blanks.
import { computed, signal } from '@preact/signals';
import { api } from '../api/client';
import type { AutomationEntry, Problem } from '../api/types';
import { emptySlots, get, isEmpty, pointer, set, type Doc, type Node, type Path } from './doc';

export const doc = signal<Doc>({ format: 1, type: 'rule', id: '', name: '', enabled: true, when: [], then: [] });
export const level = signal<'simple' | 'advanced' | 'text' | 'flow'>('simple');
export const problems = signal<Problem[]>([]);
/** Recipe use: only the blanks are filled; the rest is shown. */
export const recipeMode = signal(false);
export const answers = signal<Record<string, unknown>>({});
export const dirty = signal(false);
/** Per empty slot of a ready-made rule, the capability it wants. */
export const hints = signal<Record<string, string>>({});

const undoStack: Doc[] = [];
export const canUndo = signal(false);
/** What an undo took back, to put it back again; a new change empties it. */
const redoStack: Doc[] = [];
export const canRedo = signal(false);

export function edit(p: Path, value: unknown) {
  let d = doc.peek();
  const was = get(d, p);
  d = set(d, p, value);
  // A ready-made rule names the same sensor or lamps in several places:
  // filling one empty slot fills the others of the same role.
  if (isEmpty(was) && value && !isEmpty(value)) {
    const r = role(d, p);
    if (r) for (const q of emptySlots(d)) if (role(d, q) === r) d = set(d, q, value);
  }
  replace(d);
}

function role(d: Doc, p: Path): string | null {
  const last = p[p.length - 1];
  const parent = get(d, p.slice(0, -1)) as Node | undefined;
  if (last === 'target' && parent?.do === 'command') return `target:${parent.capability}`;
  if (last === 'value' && parent && (parent.kind === 'value_changes' || Object.keys(parent).length === 1)) return 'ref';
  return null;
}

export function replace(next: Doc) {
  undoStack.push(doc.peek());
  if (undoStack.length > 100) undoStack.shift();
  canUndo.value = true;
  redoStack.length = 0;
  canRedo.value = false;
  doc.value = next;
  dirty.value = true;
}

export function undo() {
  const prev = undoStack.pop();
  if (prev) {
    redoStack.push(doc.peek());
    doc.value = prev;
  }
  canUndo.value = undoStack.length > 0;
  canRedo.value = redoStack.length > 0;
}

export function redo() {
  const next = redoStack.pop();
  if (next) {
    undoStack.push(doc.peek());
    doc.value = next;
    dirty.value = true;
  }
  canUndo.value = undoStack.length > 0;
  canRedo.value = redoStack.length > 0;
}

export function start(d: Doc, clean = true, slotHints: Record<string, string> = {}) {
  hints.value = slotHints;
  undoStack.length = 0;
  canUndo.value = false;
  redoStack.length = 0;
  canRedo.value = false;
  doc.value = d;
  dirty.value = !clean;
  problems.value = [];
}

/** Routines and scenes that steps may run, read when the editor opens. */
export const routines = signal<Node[]>([]);
export const scenes = signal<Node[]>([]);
export const ruleIds = signal<Set<string>>(new Set());
/** The home's rules, which a step may turn on or off. */
export const rules = signal<Node[]>([]);

export async function loadKnown() {
  const docs = (l: AutomationEntry[]) => l.map((e) => e.document as unknown as Node);
  const [r, s, rl] = await Promise.all([
    api.automation('routines').then(docs, () => []),
    api.automation('scenes').then(docs, () => []),
    api.automation('rules').then(docs, () => []),
  ]);
  routines.value = r;
  scenes.value = s;
  rules.value = rl;
  ruleIds.value = new Set([...rl, ...r, ...s].map((d) => d.id as string));
}

/** Variables a step may set or read: the document's, a routine's parameters, snapshots and answers. */
export const variables = computed(() => {
  const d = doc.value;
  const out = new Set<string>();
  for (const v of [...((d.variables as Node[]) ?? []), ...((d.parameters as Node[]) ?? [])]) out.add(v.name);
  const walk = (x: unknown) => {
    if (Array.isArray(x)) x.forEach(walk);
    else if (x && typeof x === 'object') {
      const n = x as Node;
      if (n.do === 'snapshot' && n.into) out.add(n.into);
      if (n.do === 'notify' && n.answer_into) out.add(n.answer_into);
      if (n.do === 'send_message') for (const k of ['answer_into', 'answered_by_into', 'reply_into']) if (n[k]) out.add(n[k]);
      if (n.do === 'ask_ai' && n.into) out.add(n.into);
      if (n.do === 'web_request' && n.into) out.add(n.into);
      if (n.do === 'set' && n.variable) out.add(n.variable);
      if (n.for_each?.as) out.add(n.for_each.as);
      Object.values(n).forEach(walk);
    }
  };
  walk(d);
  return [...out];
});

/** The problems found at a place, and every place that has a card, so each problem shows on one card only. */
export const cardPointers = new Set<string>();
export function problemsAt(p: Path): Problem[] {
  const ptr = pointer(p);
  return problems.value.filter((x) => owner(x.at) === ptr);
}
export function owner(at: string): string {
  let best = '';
  for (const c of cardPointers) if ((at === c || at.startsWith(c + '/')) && c.length > best.length) best = c;
  return best;
}
