// The rule as a flow of nodes and wires, as Node-RED draws one. The same
// document as the other views, only drawn: a node per trigger, the condition and each step; a
// fork and a join around paths that run at the same time; a check with its branches. A node is
// chosen to edit its sentence; "+" on a wire adds a step there; steps are dragged from the
// palette onto a "+"; "Try it now" lights the run up, step by step, as a dry run went.
import './flow.css';
import { signal } from '@preact/signals';
import { Fragment, type ComponentChildren } from 'preact';
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { Trace } from '../api/types';
import { Icon, type IconName } from '../kit/icons';
import { FitRow, type FitPart, type MenuLine } from '../kit/fit';
import { Button, cx } from '../kit/kit';
import { confirm } from '../kit/dialog';
import { api } from '../api/client';
import type { AutomationType } from '../api/types';
import { errorText } from '../state/errors';
import { onOperation } from '../state/live';
import { t, type Key } from '../text/t';
import { addSteps, addTrigger, askNewCondition, afterNewCondition, Conditions, messageMenu, openMenu, problemText } from './cards';
import { chatHere, hiddenNote } from './chat';
import { groupChoices, partChoices, refName } from './home';
import { Variables } from './variables';
import { pick } from './pick';
import { dateTime, isoText } from '../text/format';
import { fillIds, get, removeAt, set, insertAt, moveIn, newId, type Node, type Path } from './doc';
import { Sentence, condParts, stepParts, stepResult, triggerParts, type Part } from './say';
import { STEP_KINDS } from './kinds';
import { canRedo, canUndo, doc, problems, redo, replace, undo } from './state';
import { flowAlert, flowFocus, LOOSE, pathOf, withoutLoose } from './flowstate';
import { deadLinks, LINK, looseChains as realLoose, markOf, meetOf } from './links';
import { emptySlots, EMPTY, isEmpty } from './doc';
import { toast } from '../state/toasts';
import { addForTarget, addPiece, FrameBoxes, FrameControls, OutcomePick, PassPicker, passesOf, passPick, passResult, PIECES, pretendedSteps, pretendSteps, usedTargets } from './flow-extras';
import { dataOf, ModePick, readsMode, readsOf, type StepOutcome } from './try-with';

/** The palette's groups, in order. A kind in none of them goes in the last. */
const PALETTE: { key: Key; kinds: string[] }[] = [
  { key: 'flow.group_devices', kinds: ['command', 'apply_scene', 'put_back'] },
  { key: 'flow.group_people', kinds: ['notify', 'send_message', 'web_request', 'presence', 'set_home_mode'] },
  { key: 'flow.group_wait', kinds: ['delay', 'wait_until', 'wait_for', 'wait_message', 'race'] },
  { key: 'flow.group_logic', kinds: ['if', 'if_else', 'repeat', 'parallel', 'run_routine', 'set', 'stop'] },
];
const allKinds: { kind: string; label: Key; chat?: boolean }[] = [
  ...STEP_KINDS.map((k) => (k.kind === 'if' ? { ...k, label: 'flow.add_if_only' as Key } : k)),
  { kind: 'if_else', label: 'ed.add_step_if' },
];
type PaletteKind = (typeof allKinds)[number];
/** The kinds the palette offers now: chat's only while chat is on and the person has it. */
const paletteKinds = (): PaletteKind[] => allKinds.filter((k) => !k.chat || chatHere());
export const paletteGroups = () => {
  const kinds = paletteKinds();
  return PALETTE.map((g, j) => ({
    key: g.key,
    kinds: [
      ...g.kinds.map((k) => kinds.find((x) => x.kind === k)!).filter(Boolean),
      ...(j === PALETTE.length - 1 ? kinds.filter((x) => !PALETTE.some((q) => q.kinds.includes(x.kind))) : []),
    ],
  }));
};
function loadRecent(): string[] {
  try {
    const v = JSON.parse(localStorage.getItem('homesm.flow.recent') ?? '[]') as unknown;
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string' && allKinds.some((k) => k.kind === x)) : [];
  } catch {
    return [];
  }
}
/** What a kind of step is called, its other words to find it by, and its one-line help. */
const kindWords = (kind: string) => t(`flow.words_${kind}` as Key);
const kindHelp = (kind: string) => t(`flow.help_${kind}` as Key);

type QuickReq = { x: number; y: number; title: string; onPick: (kind: string) => void; omit?: string[] };

function QuickAdd({ req, recent, onClose }: { req: QuickReq; recent: string[]; onClose: () => void }) {
  const [q, setQ] = useState('');
  const [hi, setHi] = useState(0);
  // The search takes the keyboard at once: typing finds, Enter adds.
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => input.current?.focus(), []);
  const query = q.trim().toLowerCase();
  const ok = (k: { kind: string }) => !req.omit?.includes(k.kind);
  const recentKinds = recent.map((r) => paletteKinds().find((k) => k.kind === r)!).filter(Boolean).filter(ok);
  const groups = query
    ? [{ key: '' as const, kinds: paletteKinds().filter(ok).filter((k) => `${t(k.label)} ${kindWords(k.kind)}`.toLowerCase().includes(query)) }]
    : [...(recentKinds.length ? [{ key: 'flow.group_recent' as Key, kinds: recentKinds }] : []), ...paletteGroups().map((g) => ({ ...g, kinds: g.kinds.filter(ok) })).filter((g) => g.kinds.length)];
  const rows = groups.flatMap((g) => g.kinds);
  const pick = (kind?: string) => {
    if (!kind) return;
    onClose();
    req.onPick(kind);
  };
  let n = -1;
  return (
    <div
      class="fl-quick"
      role="dialog"
      aria-label={req.title}
      style={{ left: `${req.x}px`, top: `${req.y}px` }}
      onPointerDown={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
      onDblClick={(e) => e.stopPropagation()}
    >
      <p class="fl-quick-title">{req.title}</p>
      <div class="fl-find">
        <Icon name="search" size={14} />
        <input
          ref={input}
          class="input"
          type="search"
          placeholder={t('flow.find_step')}
          aria-label={t('flow.find_step')}
          value={q}
          onInput={(e) => {
            setQ(e.currentTarget.value);
            setHi(0);
          }}
          onKeyDown={(e) => {
            if (e.key === 'Escape') onClose();
            else if (e.key === 'ArrowDown') setHi((h) => Math.min(rows.length - 1, h + 1));
            else if (e.key === 'ArrowUp') setHi((h) => Math.max(0, h - 1));
            else if (e.key === 'Enter') pick(rows[hi]?.kind);
            else return;
            e.preventDefault();
          }}
        />
      </div>
      <div class="fl-quick-list" role="listbox" aria-label={req.title}>
        {groups.map((g) => (
          <div key={g.key || 'found'}>
            {g.key && <p class="fl-quick-group">{t(g.key)}</p>}
            {g.kinds.map((k) => {
              n++;
              const at = n;
              return (
                <button type="button" role="option" aria-selected={at === hi} key={`${g.key}-${k.kind}`} class={cx('fl-quick-item', at === hi && 'is-hi')} onMouseEnter={() => setHi(at)} onClick={() => pick(k.kind)}>
                  <Icon name={STEP_ICON[k.kind] ?? 'dot'} size={16} />
                  <span>
                    <span class="fl-quick-label">{t(k.label)}</span>
                    <span class="fl-quick-help">{kindHelp(k.kind)}</span>
                  </span>
                </button>
              );
            })}
          </div>
        ))}
        {!rows.length && <p class="muted small">{t('flow.find_none', { q: q.trim() })}</p>}
      </div>
    </div>
  );
}

function loadShut(): Record<string, boolean> {
  try {
    return JSON.parse(localStorage.getItem('homesm.flow.palette') ?? '{}') as Record<string, boolean>;
  } catch {
    return {};
  }
}

/** Where a person put the nodes of each rule, by rule and by each node's stable id. */
type Spots = Record<string, { x: number; y: number }>;
function loadSpots(): Record<string, Spots> {
  try {
    return JSON.parse(localStorage.getItem('homesm.flow.spots') ?? '{}') as Record<string, Spots>;
  } catch {
    return {};
  }
}
const spots = signal<Record<string, Spots>>(loadSpots());
function saveSpots(next: Record<string, Spots>) {
  spots.value = next;
  try {
    localStorage.setItem('homesm.flow.spots', JSON.stringify(next));
  } catch {
    // Not kept: the arrangement lasts while the page is open.
  }
}
/** A node's stable id: its step's id (and what it is of that step), a trigger's id, the condition, the end. */
function sidOf(n: GNode, d: Node): string | null {
  if (n.kind === 'trigger' && n.path) return `t:${(get(d, n.path) as Node | undefined)?.id ?? n.path[1]}`;
  if (n.kind === 'cond') return 'cond';
  if (n.kind === 'end') return n.key === 'end' ? 'end' : null;
  const id = n.step?.id as string | undefined;
  if (!id) return null;
  return `${n.kind === 'join' || n.kind === 'merge' ? 'j' : n.kind === 'fork' || n.kind === 'check' ? 'f' : 's'}:${id}`;
}

/** Where loose steps sit on the canvas, by their ids; kept while the page is open. */
const loosePos = signal<Record<string, { x: number; y: number }>>({});

/** Steps copied or cut, also across rules in this browser; the system's clipboard carries them too, as JSON. */
let clipboard: Node[] | null = null;
export const hasClip = signal(false);
/** A copy gets new ids when it is put in: its own are taken off, its triggers' too. */
function withoutIds(v: unknown): unknown {
  if (Array.isArray(v)) return v.map(withoutIds);
  if (!v || typeof v !== 'object') return v;
  const o = Object.fromEntries(Object.entries(v as object).map(([k, x]) => [k, withoutIds(x)])) as Node;
  if ('do' in o || ('kind' in o && 'event' in o)) delete o.id;
  return o;
}

/** The last dry run, shared with the page's "Try it now". */
export const flowTrace = signal<Trace | null>(null);
/** A past run is shown whole, not played back step by step as "Try it now" is. */
export const flowStill = signal(false);
type StepResult = Trace['steps'][number] & { count?: number; waiting?: boolean };

const STEP_ICON: Record<string, IconName> = {
  command: 'power', delay: 'clock', wait_until: 'clock', wait_for: 'clock', if: 'filter', repeat: 'refresh', parallel: 'cards',
  set: 'pencil', run_routine: 'list', apply_scene: 'grid', notify: 'bell', stop: 'stop', snapshot: 'copy', restore: 'history', presence: 'users',
  web_request: 'globe', send_message: 'chat', wait_message: 'chat',
};

type Kind = 'trigger' | 'cond' | 'step' | 'fork' | 'join' | 'check' | 'merge' | 'end' | 'empty' | 'group' | 'loose' | 'mark' | 'meet';
const isEitherPar = (s: Node) => {
  const b = s.do === 'parallel' && s.continue_after === 1 ? (s.branches as Node[][]) : null;
  return !!b && b.length === 2 && b[1]!.length === 1 && !!meetOf(b[1]![0]!);
};
const isLinkPar = (s: Node) => {
  const b = s.do === 'parallel' && s.continue_after === undefined ? (s.branches as Node[][]) : null;
  return !!b && b.length === 2 && b[0]!.length > 0 && b[1]!.length > 0 && !!markOf(b[1]![b[1]!.length - 1]!);
};
/** Steps in `v`, the containers too; not a link's mark or wait. */
const stepCount = (v: unknown): number =>
  Array.isArray(v)
    ? v.reduce<number>((a, x) => a + stepCount(x), 0)
    : v && typeof v === 'object'
      ? (typeof (v as Node).do === 'string' && (v as Node).do !== '__chain' && !markOf(v as Node) && !meetOf(v as Node) ? 1 : 0) + Object.values(v as Node).reduce<number>((a, x) => a + stepCount(x), 0)
      : 0;
const GONE = '__gone';
const ungone = (v: unknown): unknown =>
  Array.isArray(v) ? v.filter((x) => !(x && typeof x === 'object' && GONE in (x as object))).map(ungone) : v && typeof v === 'object' ? Object.fromEntries(Object.entries(v as object).map(([k, x]) => [k, ungone(x)])) : v;
/** A link left with one end goes: its mark, its "wait for both" (an "either" wait leaves the steps
 * before it) and its variable. A loose chain left with no step of its own goes too. */
function tidyLinks<T>(d: T): T {
  let next = d as unknown as Node;
  const loose = Array.isArray(next[LOOSE]) ? (next[LOOSE] as Node[]) : null;
  if (loose) {
    const keep = loose.filter((c) => ((c.steps as Node[]) ?? []).some((s) => !markOf(s) && !meetOf(s)));
    if (keep.length !== loose.length) next = keep.length ? set(next, [LOOSE], keep) : withoutLoose(next);
  }
  const marks = new Set<string>();
  const meets = new Set<string>();
  const scan = (v: unknown): void => {
    if (Array.isArray(v)) v.forEach(scan);
    else if (v && typeof v === 'object') {
      const o = v as Node;
      const a = markOf(o);
      const b = meetOf(o);
      if (a) marks.add(a);
      if (b) meets.add(b);
      Object.values(o).forEach(scan);
    }
  };
  scan(next.then);
  scan(next[LOOSE]);
  const dead = new Set<string>();
  for (const name of [...marks, ...meets]) if (!marks.has(name) || !meets.has(name)) dead.add(name);
  for (const v of (next.variables as Node[]) ?? []) if (LINK.test(v.name as string) && !marks.has(v.name as string) && !meets.has(v.name as string)) dead.add(v.name as string);
  if (!dead.size) return next as unknown as T;
  const strip = (v: unknown): unknown => {
    if (Array.isArray(v))
      return v.flatMap((x) => {
        if (x && typeof x === 'object') {
          const o = x as Node;
          const name = markOf(o) ?? meetOf(o);
          if (name && dead.has(name)) return [];
          if (isEitherPar(o)) {
            const w = meetOf((o.branches as Node[][])[1]![0]!);
            if (w && dead.has(w)) return strip((o.branches as Node[][])[0]) as Node[];
          }
        }
        return [strip(x)];
      });
    if (v && typeof v === 'object') return Object.fromEntries(Object.entries(v as Node).map(([k, x]) => [k, k === 'variables' || k === 'when' ? x : strip(x)]));
    return v;
  };
  next = strip(next) as Node;
  const vars = ((next.variables as Node[]) ?? []).filter((v) => !dead.has(v.name as string));
  return set(next, ['variables'], vars.length ? vars : undefined) as unknown as T;
}
/** Deletes the steps at `paths`, with the marks just after them (links from them) and the "wait for
 * both" just before them (links into them), then any link left with one end. */
function dropSteps<T>(d: T, paths: Path[]): T {
  let next = structuredClone(d) as unknown as Node;
  for (const q of paths) {
    const list = q.slice(0, -1);
    const i = q[q.length - 1] as number;
    const arr = (get(next, list) as Node[] | undefined) ?? [];
    const gone = [i];
    for (let k = i + 1; k < arr.length && markOf(arr[k]!); k++) gone.push(k);
    for (let k = i - 1; k >= 0 && meetOf(arr[k]!); k--) gone.push(k);
    for (const k of gone) if (arr[k]) next = set(next, [...list, k], { ...(get(next, [...list, k]) as Node), [GONE]: true });
  }
  return tidyLinks(ungone(next) as T);
}
type GNode = { key: string; kind: Kind; x: number; y: number; w: number; h: number; path?: Path; list?: Path; i?: number; step?: Node; text?: string; icon?: IconName; title?: string; either?: boolean };
type GEdge = { key: string; x1: number; y1: number; x2: number; y2: number; insert?: { list: Path; at: number }; label?: string; tone?: Kind | 'ok'; steps?: string[]; owner?: string };

const NW = 196; // a node's width
const GAP = 64; // between nodes along the flow
const GAPC = 22; // between paths across it
const DOT = 30; // a fork, join, merge or end
const words = (parts: Part[]) => parts.map((x) => (typeof x === 'string' ? x : x.text)).join(' ').replace(/\s+/g, ' ').replace(/ ([,.])/g, '$1').trim();
const nodeH = (text: string) => 26 + Math.min(4, Math.max(1, Math.ceil(text.length / 24))) * 17;

/** A path's number, with the numbers of the paths it is inside: "2", "1.2". */
/** "a", "a and b", "a, b and c". */
const andList = (xs: string[]) => (xs.length < 2 ? (xs[0] ?? '') : `${xs.slice(0, -1).join(', ')} ${t('flow.and')} ${xs[xs.length - 1]}`);
/** What a "+" adds to, in words: what repeats, an option, a path, "otherwise", or after a repeat. */
function plusTitle(d: Node, ins: { list: Path; at: number }): string {
  const L = ins.list;
  const last = L[L.length - 1];
  const owner = get(d, L.slice(0, last === 'then' || last === 'else' ? (last === 'then' ? -3 : -1) : -2)) as Node | undefined;
  if (last === 'steps' && L[L.length - 2] === 'reminder') return t('flow.add_in_reminder');
  if (last === 'steps') return t('flow.add_in_repeat');
  if (last === 'timed_out') return t('flow.add_in_late');
  if (last === 'failed') return t('flow.add_in_failed');
  if (last === 'else') return get(d, L) ? t('flow.add_in_otherwise') : t('flow.add_none_fits');
  if (last === 'then' && L.length > 1 && owner?.do === 'if') return t('flow.add_in_option');
  if (typeof last === 'number' && L[L.length - 2] === 'branches' && (get(d, L.slice(0, -2)) as Node | undefined)?.do === 'parallel') return t('flow.add_in_path');
  if ((get(d, [...L, ins.at - 1]) as Node | undefined)?.do === 'repeat') return t('flow.add_after_repeat');
  return t('flow.add_here');
}
function pathNumber(p: Path, j: number): string {
  const outer: number[] = [];
  for (let k = 0; k < p.length - 1; k++)
    if (p[k] === 'branches' && (get(doc.peek(), p.slice(0, k)) as Node | undefined)?.do === 'parallel') outer.push((p[k + 1] as number) + 1);
  return [...outer, j + 1].join('.');
}

type Chain = { steps: Node[]; lp: Path; x: number; y: number };
/** A node of a loose chain: its path starts with LOOSE. */
const isLoose = (n?: GNode) => n?.path?.[0] === LOOSE;
/** The chain a loose node is in, and where in it: [LOOSE, k, 'steps', i]. */
const chainAt = (n?: GNode): { k: number; i: number } | null =>
  isLoose(n) && n!.path!.length === 4 && n!.path![2] === 'steps' ? { k: n!.path![1] as number, i: n!.path![3] as number } : null;

/** Lays a rule out along x (left to right) or y (top to bottom on a phone); loose chains where they were put. */
function layout(d: Node, vertical: boolean, chains: Chain[] = []) {
  const nodes: GNode[] = [];
  const edges: GEdge[] = [];
  // Along the flow ("main") and across it ("cross"), turned into x and y at the end.
  const main = (w: number, h: number) => (vertical ? h : w);
  const cross = (w: number, h: number) => (vertical ? w : h);
  type Size = { m: number; c: number };
  const stepText = (s: Node, p: Path) => words(stepParts(s, p));
  /** A repeat's heading: "Repeat until <condition>", with its limits. */
  const repeatText = (s: Node, p: Path) => {
    const parts = stepParts(s, p);
    const c = (s.while ?? s.until) as Node | undefined;
    return c ? words([parts[0]!, ...condParts(c, [...p, s.while ? 'while' : 'until']), ...parts.slice(1)]) : words(parts);
  };

  function sizeStep(s: Node, p: Path): Size {
    if (isEitherPar(s)) {
      const head = (s.branches as Node[][])[0]!;
      if (!head.length) return { m: DOT, c: DOT };
      const a = sizeSeq(head, [...p, 'branches', 0]);
      return { m: a.m + GAP + DOT, c: a.c };
    }
    if (isLinkPar(s)) {
      // The rest of the path inline, the link's steps on a row below.
      const a = sizeSeq((s.branches as Node[][])[0]!, [...p, 'branches', 0]);
      const b = sizeSeq((s.branches as Node[][])[1]!, [...p, 'branches', 1]);
      return { m: Math.max(a.m, b.m), c: 2 * (a.c / 2 + GAPC + b.c) };
    }
    if (s.do === 'parallel' || s.do === 'if') {
      const lists = s.do === 'parallel' ? (s.branches as Node[][]).map((_, j) => [...p, 'branches', j]) : branchLists(s, p);
      const sizes = lists.map((l) => sizeSeq(get(doc.peek(), l) ?? [], l));
      const m = Math.max(...sizes.map((x) => x.m));
      const c = sizes.reduce((a, x) => a + x.c, 0) + GAPC * (sizes.length - 1);
      return { m: DOT + GAP + labelRoom(s) + m + GAP + DOT, c };
    }
    if (markOf(s) || meetOf(s)) return { m: DOT, c: DOT };
    if (s.do === 'repeat') {
      const inner = sizeSeq((s.steps as Node[]) ?? [], [...p, 'steps']);
      const head = nodeH(repeatText(s, p));
      return { m: Math.max(inner.m + 2 * repeatPad(s), main(NW, head)) + 32, c: inner.c + cross(NW, head) + 40 };
    }
    const h = nodeH(stepText(s, p));
    if (hasLate(s) || hasRem(s)) {
      // The reminder's lane above the wait, the lane for when it takes too long below it.
      const late = hasLate(s) ? sizeSeq(s[lateKey(s)] as Node[], [...p, lateKey(s)]) : null;
      const rem = hasRem(s) ? sizeSeq((s.reminder as Node).steps as Node[], [...p, 'reminder', 'steps']) : null;
      const half = cross(NW, h) / 2;
      const lanes = Math.max(late?.m ?? 0, rem?.m ?? 0, DOT) + (rem && !late ? GAP / 2 + DOT : 0);
      return {
        m: main(NW, h) + GAP + labelRoom({ do: 'if' }) + lanes + GAP + (late ? DOT : 0),
        c: 2 * Math.max(late ? half + GAPC + late.c : half, rem ? half + GAPC + rem.c : half),
      };
    }
    return { m: main(NW, h), c: cross(NW, h) };
  }
  /** A wait with its own steps for when its limit runs out. */
  const hasLate = (s: Node) => ((s.do === 'wait_until' || s.do === 'wait_for') && Array.isArray(s.timed_out)) || ((s.do === 'command' || s.do === 'send_message') && Array.isArray(s.failed));
  /** Where a step's lane for its other way out is: a wait's when it takes too long, a command's when it fails. */
  const lateKey = (s: Node) => (s.do === 'command' || s.do === 'send_message' ? 'failed' : 'timed_out');
  /** A wait with a reminder: steps beside it once it has waited a while. */
  const hasRem = (s: Node) => (s.do === 'wait_until' || s.do === 'wait_for') && Array.isArray((s.reminder as Node | undefined)?.steps);
  /** Room after a check for its options' labels (their conditions), when they sit on the wire. */
  const labelRoom = (s: Node) => (vertical ? 0 : s.do === 'if' ? 96 : 24);
  /** Room inside a repeat before its first and after its last step, for their "+"; none when empty. */
  const repeatPad = (s: Node) => (((s.steps as Node[]) ?? []).some((x) => !markOf(x)) ? GAP / 2 : 0);
  // Where each link leaves: the end of the step before its mark.
  const markAt: Record<string, { m: number; c: number }> = {};
  function sizeSeq(list: Node[], p: Path): Size {
    const shown = list.map((s, i) => [s, i] as const).filter(([s]) => !markOf(s));
    if (!shown.length) return { m: DOT, c: DOT };
    const sizes = shown.map(([s, i]) => sizeStep(s, [...p, i]));
    return { m: sizes.reduce((a, x) => a + x.m, 0) + GAP * (sizes.length - 1), c: Math.max(...sizes.map((x) => x.c)) };
  }
  /** A check's lanes: one per option, and "otherwise" last, drawn even before it has steps ("None fits"). */
  function branchLists(s: Node, p: Path): Path[] {
    return [...(s.branches as Node[]).map((_, j) => [...p, 'branches', j, 'then']), [...p, 'else']];
  }
  // A point: (m along the flow, c across it) in x and y.
  const pt = (m: number, c: number) => (vertical ? { x: c, y: m } : { x: m, y: c });
  const box = (key: string, kind: Kind, m: number, cMid: number, w: number, h: number, extra: Partial<GNode>) => {
    const p = pt(m, cMid);
    const node = vertical ? { x: p.x - w / 2, y: p.y } : { x: p.x, y: p.y - h / 2 };
    nodes.push({ key, kind, w, h, ...node, ...extra });
  };
  const wire = (key: string, a: { m: number; c: number }, b: { m: number; c: number }, extra: Partial<GEdge> = {}) => {
    const p1 = pt(a.m, a.c);
    const p2 = pt(b.m, b.c);
    edges.push({ key, x1: p1.x, y1: p1.y, x2: p2.x, y2: p2.y, ...extra });
  };
  type Ports = { in: { m: number; c: number }; out: { m: number; c: number }; first?: string };

  /** Places a list of steps from `m0` along the flow, centred on `cMid`; `from` wires into it. */
  function placeSeq(list: Node[], lp: Path, m0: number, cMid: number, from: { m: number; c: number }, label?: string, tone?: Kind): Ports {
    if (!list.length) {
      box(`empty:${lp.join('/')}`, 'empty', m0, cMid, DOT, DOT, { list: lp, i: 0 });
      wire(`w:${lp.join('/')}:0`, from, { m: m0, c: cMid }, { insert: { list: lp, at: 0 }, label, tone });
      return { in: { m: m0, c: cMid }, out: { m: m0 + DOT, c: cMid } };
    }
    let m = m0;
    let prev = from;
    let first = true;
    for (let i = 0; i < list.length; i++) {
      const s = list[i]!;
      const p = [...lp, i];
      // A link's mark is not drawn: its dashed wire leaves from where the path is at that point.
      const mk = markOf(s);
      if (mk) {
        markAt[mk] = prev;
        continue;
      }
      const size = sizeStep(s, p);
      wire(`w:${lp.join('/')}:${i}`, prev, { m, c: cMid }, { insert: { list: lp, at: i }, label: first ? label : undefined, tone: first ? tone : undefined });
      first = false;
      prev = placeStep(s, p, lp, i, m, cMid, size);
      m += size.m + GAP;
    }
    return { in: { m: m0, c: cMid }, out: prev };
  }
  function placeStep(s: Node, p: Path, lp: Path, i: number, m: number, cMid: number, size: Size): { m: number; c: number } {
    if (isEitherPar(s)) {
      // The steps before the meeting point inline, then the one meeting point, marked "either".
      const l0 = [...p, 'branches', 0];
      const head = (s.branches as Node[][])[0]!;
      const wait = (s.branches as Node[][])[1]![0]!;
      let at = { m, c: cMid };
      let mm = m;
      if (head.length) {
        const out = placeSeq(head, l0, m, cMid, { m, c: cMid });
        const lead = edges.findIndex((e) => e.key === `w:${l0.join('/')}:0`);
        if (lead >= 0) edges.splice(lead, 1);
        at = out.out;
        mm = out.out.m + GAP;
        wire(`w:${l0.join('/')}:${head.length}`, at, { m: mm, c: cMid }, { insert: { list: l0, at: head.length } });
      }
      box(`n:${[...p, 'branches', 1, 0].join('/')}`, 'meet', mm, cMid, DOT, DOT, { path: [...p, 'branches', 1, 0], list: [...p, 'branches', 1], i: 0, step: wait, title: t('flow.meet_either'), either: true });
      return { m: mm + DOT, c: cMid };
    }
    if (isLinkPar(s)) {
      // Drawn as a link, not as a split: the rest of the path goes on inline from where the wire
      // into this step ends; the link's steps hang below, reached by a dashed wire from the step before.
      const l0 = [...p, 'branches', 0];
      const l1 = [...p, 'branches', 1];
      const b0 = (s.branches as Node[][])[0]!;
      const b1 = (s.branches as Node[][])[1]!;
      const s0 = sizeSeq(b0, l0);
      const s1 = sizeSeq(b1, l1);
      const out = placeSeq(b0, l0, m, cMid, { m, c: cMid });
      const lead = edges.findIndex((e) => e.key === `w:${l0.join('/')}:0`);
      if (lead >= 0) edges.splice(lead, 1);
      const below = cMid + s0.c / 2 + GAPC + s1.c / 2;
      const before = edges.length;
      placeSeq(b1, l1, m, below, { m: m - GAP, c: cMid }, undefined, 'meet');
      for (let k = before; k < edges.length; k++) edges[k]!.tone = 'meet';
      return out.out;
    }
    if (s.do === 'parallel' || s.do === 'if') {
      const isPar = s.do === 'parallel';
      const lists = isPar ? (s.branches as Node[][]).map((_, j) => [...p, 'branches', j]) : branchLists(s, p);
      const conds = isPar ? [] : (s.branches as Node[]).map((b, j) => (isEmpty(b.when) ? t('flow.check_choose') : words(condParts(b.when, [...p, 'branches', j, 'when']))));
      const firstEdge = edges.length;
      box(`n:${p.join('/')}`, isPar ? 'fork' : 'check', m, cMid, DOT, DOT, { path: p, list: lp, i, step: s, icon: isPar ? 'cards' : 'filter', title: isPar ? t('ed.parallel') : t('flow.check') });
      const sizes = lists.map((l) => sizeSeq(get(doc.peek(), l) ?? [], l));
      let c = cMid - size.c / 2;
      const endM = m + size.m - DOT;
      const outs: { m: number; c: number }[] = [];
      // The last step of the rule that runs paths: each path ends on its own, open, as in Node-RED.
      // Not when it goes on after the first or some of them: its join keeps that choice in view.
      const after = isPar ? ((s.continue_after as number | undefined) ?? lists.length) : lists.length;
      const open = isPar && after >= lists.length && lp.length === 1 && lp[0] === 'then' && i === ((get(doc.peek(), lp) as Node[]) ?? []).length - 1;
      lists.forEach((l, j) => {
        const mid = c + sizes[j]!.c / 2;
        const label = isPar ? t('ed.path_n', { n: pathNumber(p, j) }) : j < conds.length ? conds[j]! : s.else ? t('flow.check_otherwise') : t('flow.none_fits');
        const ports = placeSeq(get(doc.peek(), l) ?? [], l, m + DOT + GAP + labelRoom(s), mid, { m: m + DOT, c: cMid }, label, isPar ? 'fork' : 'check');
        outs.push(ports.out);
        const len = ((get(doc.peek(), l) as Node[]) ?? []).length;
        if (open) {
          wire(`j:${l.join('/')}`, ports.out, { m: ports.out.m + GAP / 2, c: mid }, len ? { insert: { list: l, at: len } } : {});
          box(`e:${l.join('/')}`, 'end', ports.out.m + GAP / 2, mid, DOT * 0.6, DOT * 0.6, { title: t('flow.end'), list: l, i: len });
        } else wire(`j:${l.join('/')}`, ports.out, { m: endM, c: cMid }, len ? { insert: { list: l, at: len } } : {});
        c += sizes[j]!.c + GAPC;
      });
      // A click on an option's label opens the check, where its condition is set.
      if (!isPar) for (let k = firstEdge; k < edges.length; k++) if (edges[k]!.tone === 'check' && edges[k]!.label) edges[k]!.owner ??= `n:${p.join('/')}`;
      if (open) {
        openEnd = true;
        return { m: endM + DOT, c: cMid };
      }
      const joinTitle = after >= lists.length ? t('flow.join_all') : after === 1 ? t('flow.join_first_title') : t('flow.join_n_title', { n: after });
      box(`j:${p.join('/')}`, isPar ? 'join' : 'merge', endM, cMid, DOT, DOT, { path: p, step: s, title: isPar ? joinTitle : '' });
      return { m: endM + DOT, c: cMid };
    }
    if (s.do === 'repeat') {
      const text = repeatText(s, p);
      const h = nodeH(text);
      const inner = sizeSeq((s.steps as Node[]) ?? [], [...p, 'steps']);
      // A group around the repeated steps, its sentence at the top.
      const g = vertical ? { x: cMid - size.c / 2, y: m } : { x: m, y: cMid - size.c / 2 };
      nodes.push({ key: `g:${p.join('/')}`, kind: 'group', x: g.x, y: g.y, w: vertical ? size.c : size.m, h: vertical ? size.m : size.c, path: p, list: lp, i, step: s, text, icon: 'refresh' });
      const top = cMid - size.c / 2 + cross(NW, h) + 24;
      const list = (s.steps as Node[]) ?? [];
      const pad = repeatPad(s);
      const ports = placeSeq(list, [...p, 'steps'], m + 16 + pad, top + inner.c / 2, { m, c: cMid });
      if (!pad) return { m: Math.max(ports.out.m, m + size.m), c: cMid };
      // After the last repeated step, still inside: its own wire to the group's edge, with a "+".
      const endM = m + size.m;
      wire(`r:${p.join('/')}`, ports.out, { m: endM, c: ports.out.c }, { insert: { list: [...p, 'steps'], at: list.length } });
      return { m: endM, c: ports.out.c };
    }
    const mark = markOf(s);
    if (mark) {
      box(`n:${p.join('/')}`, 'mark', m + DOT * 0.35, cMid, DOT * 0.3, DOT * 0.3, { path: p, list: lp, i, step: s, title: t('flow.mark') });
      return { m: m + DOT, c: cMid };
    }
    const meet = meetOf(s);
    if (meet) {
      box(`n:${p.join('/')}`, 'meet', m, cMid, DOT, DOT, { path: p, list: lp, i, step: s, title: t('flow.meet') });
      return { m: m + DOT, c: cMid };
    }
    const text = stepText(s, p);
    box(`n:${p.join('/')}`, 'step', m, cMid, NW, nodeH(text), { path: p, list: lp, i, step: s, text, icon: STEP_ICON[s.do] ?? 'dot' });
    if (hasRem(s)) {
      // The reminder: its own lane above, from the wait; it ends there, and the wait goes on.
      const key = `n:${p.join('/')}`;
      const out = { m: m + main(NW, nodeH(text)), c: cMid };
      const rl = [...p, 'reminder', 'steps'];
      const list = (s.reminder as Node).steps as Node[];
      const rem = sizeSeq(list, rl);
      const above = cMid - cross(NW, nodeH(text)) / 2 - GAPC - rem.c / 2;
      const first = edges.length;
      const ports = placeSeq(list, rl, out.m + GAP + labelRoom({ do: 'if' }), above, out, t('flow.wait_remind', { after: isoText((s.reminder as Node).after as string, 'short') }), 'meet');
      for (let k = first; k < edges.length; k++) {
        if (edges[k]!.label) edges[k]!.owner ??= key;
        edges[k]!.tone ??= 'meet';
      }
      wire(`rj:${rl.join('/')}`, ports.out, { m: ports.out.m + GAP / 2, c: above }, list.length ? { insert: { list: rl, at: list.length }, tone: 'meet' } : { tone: 'meet' });
      box(`re:${rl.join('/')}`, 'end', ports.out.m + GAP / 2, above, DOT * 0.6, DOT * 0.6, { title: t('flow.wait_remind_end'), list: rl, i: list.length });
      if (!hasLate(s)) return out;
    }
    if (hasLate(s)) {
      const key = `n:${p.join('/')}`;
      const out = { m: m + main(NW, nodeH(text)), c: cMid };
      const ll = [...p, lateKey(s)];
      const list = s[lateKey(s)] as Node[];
      const late = sizeSeq(list, ll);
      const cmd = s.do === 'command' || s.do === 'send_message';
      const endM = m + size.m - DOT;
      const below = cMid + cross(NW, nodeH(text)) / 2 + GAPC + late.c / 2;
      const limit = s.timeout ? isoText(s.timeout as string, 'short') : '';
      const first = edges.length;
      wire(`ok:${p.join('/')}`, out, { m: endM, c: cMid }, { label: cmd ? t('flow.cmd_ok') : t('flow.wait_in_time'), tone: 'ok' });
      const ports = placeSeq(list, ll, out.m + GAP + labelRoom({ do: 'if' }), below, out, cmd ? t('flow.cmd_failed') : t('flow.wait_late', { limit }), 'check');
      for (let k = first; k < edges.length; k++) if (edges[k]!.label) edges[k]!.owner ??= key;
      if ((cmd ? s.on_failure : s.on_timeout) === 'stop') {
        wire(`j:${ll.join('/')}`, ports.out, { m: ports.out.m + GAP / 2, c: below }, list.length ? { insert: { list: ll, at: list.length } } : {});
        box(`e:${ll.join('/')}`, 'end', ports.out.m + GAP / 2, below, DOT * 0.6, DOT * 0.6, { title: t('flow.wait_stops'), list: ll, i: list.length });
      } else wire(`j:${ll.join('/')}`, ports.out, { m: endM, c: cMid }, list.length ? { insert: { list: ll, at: list.length } } : {});
      box(`j:${p.join('/')}`, 'merge', endM, cMid, DOT, DOT, { path: p, step: s, title: '' });
      return { m: endM + DOT, c: cMid };
    }
    return { m: m + main(NW, nodeH(text)), c: cMid };
  }

  // Set when the rule ends with paths that end open: no shared end then.
  let openEnd = false;
  // The triggers, stacked across the flow; then the condition; then the steps; then the end.
  const when = (d.when as Node[]) ?? [];
  const tSizes = when.map((tr, i) => nodeH(words(triggerParts(tr, ['when', i]))));
  const tCross = tSizes.reduce((a, h) => a + cross(NW, h), 0) + GAPC * Math.max(0, when.length - 1);
  const steps = (d.then as Node[]) ?? [];
  const body = sizeSeq(steps, ['then']);
  const cMid = Math.max(tCross, body.c, 120) / 2 + 20;
  let c = cMid - tCross / 2;
  const tm = 20;
  const tOut: { m: number; c: number }[] = [];
  when.forEach((tr, i) => {
    const h = tSizes[i]!;
    const mid = c + cross(NW, h) / 2;
    box(`t:${i}`, 'trigger', tm, mid, NW, h, { path: ['when', i], text: words(triggerParts(tr, ['when', i])), icon: 'bolt' });
    tOut.push({ m: tm + main(NW, h), c: mid });
    c += cross(NW, h) + GAPC;
  });
  // "Also when…" and the rule's settings, after the last trigger: below it, or beside it where the flow runs down.
  const addAt = pt(tm, when.length ? c + (vertical ? 0 : 18) : cMid - (vertical ? NW / 2 : 0));
  let m = tm + Math.max(...when.map((_, i) => main(NW, tSizes[i]!)), main(NW, 60)) + GAP;
  let from = { m, c: cMid };
  if (d.if) {
    const text = words(condParts(d.if, ['if']));
    const h = nodeH(text);
    box('cond', 'cond', m, cMid, NW, h, { path: ['if'], text, icon: 'filter' });
    tOut.forEach((o, i) => wire(`tw:${i}`, o, { m, c: cMid }));
    from = { m: m + main(NW, h), c: cMid };
    m += main(NW, h) + GAP;
  } else {
    // The triggers meet where the steps start.
    tOut.forEach((o, i) => wire(`tw:${i}`, o, { m: m - GAP / 2, c: cMid }));
    from = { m: m - GAP / 2, c: cMid };
  }
  const ports = placeSeq(steps, ['then'], m, cMid, from);
  const endM = ports.out.m + GAP;
  if (!openEnd) {
    if (steps.length) wire('end', ports.out, { m: endM, c: cMid }, { insert: { list: ['then'], at: steps.length } });
    box('end', 'end', endM, cMid, DOT, DOT, { title: t('flow.end') });
  }
  // Loose chains: laid out as the flow is, from where they were put, with no wire into their first step.
  for (const ch of chains) {
    const startM = vertical ? ch.y : ch.x;
    const midC = vertical ? ch.x + NW / 2 : ch.y + 28;
    placeSeq(ch.steps, ch.lp, startM, midC, { m: startM - 1, c: midC });
    const lead = `w:${ch.lp.join('/')}:0`;
    const at = edges.findIndex((e) => e.key === lead);
    if (at >= 0) edges.splice(at, 1);
  }
  for (const meetNode of nodes.filter((n) => n.kind === 'meet')) {
    const v = meetOf(meetNode.step!);
    const leave = v ? markAt[v] : undefined;
    if (!v || !leave) continue;
    const from = pt(leave.m, leave.c);
    const to = vertical ? { x: meetNode.x + meetNode.w / 2, y: meetNode.y } : { x: meetNode.x, y: meetNode.y + meetNode.h / 2 };
    edges.push({ key: `link:${v}`, x1: from.x, y1: from.y, x2: to.x, y2: to.y, tone: 'meet' });
  }
  const xs = nodes.flatMap((n) => [n.x, n.x + n.w]);
  if (vertical && when.length) xs.push(addAt.x + NW + 60);
  const ys = nodes.flatMap((n) => [n.y, n.y + n.h]);
  return { nodes, edges, addAt, w: Math.max(...xs) + 40, h: Math.max(...ys) + 40, minX: Math.min(...xs) - 40, minY: Math.min(...ys) - 40 };
}

/** A wire: a curve from one node's out side to the next one's in side, as Node-RED draws them. */
function curve(e: GEdge, vertical: boolean): string {
  if (vertical) {
    const dy = Math.max(24, (e.y2 - e.y1) / 2);
    return `M${e.x1},${e.y1} C${e.x1},${e.y1 + dy} ${e.x2},${e.y2 - dy} ${e.x2},${e.y2}`;
  }
  const dx = Math.max(24, (e.x2 - e.x1) / 2);
  return `M${e.x1},${e.y1} C${e.x1 + dx},${e.y1} ${e.x2 - dx},${e.y2} ${e.x2},${e.y2}`;
}

/** A step's result in the dry run, as a tone: done, waited, failed or skipped. */
function toneOf(result: string | undefined): string | undefined {
  if (!result) return undefined;
  if (/fail|error/.test(result)) return 'bad';
  if (/time|unknown|no_/.test(result)) return 'warn';
  if (/skip/.test(result)) return 'off';
  return 'ok';
}

/** What a try may be given: a step to start at, values to read as if devices reported them. */
export type TryOpts = { from?: string; pretend?: { value: { device: string; part: string; capability: string; value: string }; data: unknown }[]; pretend_steps?: StepOutcome[]; pretend_home_mode?: string };

export function FlowView({ onTry, runs }: { onTry?: (o?: TryOpts) => void; runs?: () => Promise<Trace[]> }) {
  const d = doc.value;
  const wrap = useRef<HTMLDivElement>(null);
  const [vertical, setVertical] = useState(false);
  const [view, setView] = useState({ x: 0, y: 0, k: 1 });
  const [sel, setSel] = useState<string | null>(null);
  // A step dragged from the palette: where the pointer is, and the wire it would land on.
  // The steps being moved, by their paths in the document, in the order of the flow.
  type Move = { paths: Path[]; text: string };
  // Steps chosen together (Ctrl, Cmd or Shift + click, a box drawn with Shift, or the Select mode).
  const [many, setMany] = useState<string[]>([]);
  const [selecting, setSelecting] = useState(false);
  const [box, setBox] = useState<{ x0: number; y0: number; x1: number; y1: number } | null>(null);
  const [drag, setDrag] = useState<{ kind?: string; move?: Move; loose?: { k: number; id: string; dx: number; dy: number }; spot?: { start: Spots; paths: Path[] }; x: number; y: number; ox: number; oy: number; moved: boolean } | null>(null);
  const [target, setTarget] = useState<string | null>(null);
  const [shown, setShown] = useState<number>(Infinity);
  // Chains not wired yet: where they were put, else in a row below the flow.
  const looseChains = Array.isArray(d[LOOSE]) ? (d[LOOSE] as Node[]) : [];
  const base = layout(withoutLoose(d), vertical);
  const g = layout(
    withoutLoose(d),
    vertical,
    looseChains.map((ch, k) => {
      const pos = (ch.id && loosePos.value[ch.id as string]) || { x: base.minX + 60 + k * (NW + 60), y: base.h + 30 };
      return { steps: (ch.steps as Node[]) ?? [], lp: [LOOSE, k, 'steps'], x: pos.x, y: pos.y };
    }),
  );
  // The ports of each node where the automatic layout put it; each wire's ends found among them.
  const portIn = (n: GNode) => (vertical ? { x: n.x + n.w / 2, y: n.y } : { x: n.x, y: n.y + n.h / 2 });
  const portOut = (n: GNode) => (vertical ? { x: n.x + n.w / 2, y: n.y + n.h } : { x: n.x + n.w, y: n.y + n.h / 2 });
  const near = (a: { x: number; y: number }, b: { x: number; y: number }) => Math.abs(a.x - b.x) < 1.5 && Math.abs(a.y - b.y) < 1.5;
  const ends = g.edges.map((e) => ({
    from: g.nodes.find((n) => n.kind !== 'group' && near(portOut(n), { x: e.x1, y: e.y1 })),
    to: g.nodes.find((n) => n.kind !== 'group' && near(portIn(n), { x: e.x2, y: e.y2 })),
  }));
  const ruleKey = (d.id as string) || 'new';
  const mine = spots.value[ruleKey] ?? {};
  for (const n of g.nodes) {
    const sid = sidOf(n, d);
    const at = sid ? mine[sid] : undefined;
    if (at) {
      n.x = at.x;
      n.y = at.y;
    }
  }
  g.edges.forEach((e, k) => {
    const { from, to } = ends[k]!;
    if (from) ({ x: e.x1, y: e.y1 } = portOut(from));
    if (to) ({ x: e.x2, y: e.y2 } = portIn(to));
  });
  const hasSpots = Object.keys(mine).length > 0;
  const [tidied, setTidied] = useState<Spots | null>(null);
  const tidy = () => {
    setTidied(mine);
    const next = { ...spots.value };
    delete next[ruleKey];
    saveSpots(next);
  };
  const untidy = () => {
    if (!tidied) return;
    saveSpots({ ...spots.value, [ruleKey]: tidied });
    setTidied(null);
  };
  // The steps that have something to fix: a blank to fill, a problem the core found, or no wire yet.
  const issuePaths: Path[] = [...emptySlots(withoutLoose(d)), ...problems.value.map((x) => pathOf(x.at))];
  const nodeAt = (q: Path): GNode | undefined => {
    let best: GNode | undefined;
    for (const n of g.nodes) {
      if (!n.path || n.kind === 'join' || n.kind === 'merge') continue;
      const np = n.path;
      if (np.length <= q.length && np.every((x, k) => x === q[k]) && (!best || np.length > best.path!.length)) best = n;
    }
    return best;
  };
  const issues = new Set(issuePaths.map((q) => nodeAt(q)?.key).filter((k): k is string => !!k));
  type Fix = { key: string; what: string; text: string; fail: boolean };
  const fixes: Fix[] = [];
  const gone = new Map<string, Set<string>>();
  const deviceAt = (q: Path): string | undefined => {
    for (let k = q.length; k >= 0; k--) {
      const v = get(d, q.slice(0, k)) as Node | string | undefined;
      if (v && typeof v === 'object' && typeof v.device === 'string') return v.device;
    }
    return undefined;
  };
  const addFix = (n: GNode | undefined, text: string, fail: boolean) => {
    if (n && !fixes.some((f) => f.key === n.key && f.text === text)) fixes.push({ key: n.key, what: n.text ?? n.title ?? '', text, fail });
  };
  for (const q of emptySlots(withoutLoose(d))) addFix(nodeAt(q), t('problem.blank_left'), false);
  const noTrigger = problems.value.some((x) => x.at === '/when');
  for (const x of problems.value) {
    if (x.at === '/when') continue;
    const q = pathOf(x.at);
    const n = nodeAt(q);
    if (x.code === 'shape' && n && fixes.some((f) => f.key === n.key)) continue;
    const dev = x.code === 'unknown_id' ? deviceAt(q) : undefined;
    if (dev && n) gone.set(dev, (gone.get(dev) ?? new Set()).add(n.key));
    else addFix(n, problemText(x), true);
  }
  // One entry per loose chain, on its first step drawn (not its join, nor a link's mark or wait).
  const realChains = new Set(realLoose(d));
  const counted = new Set<number>();
  for (const n of g.nodes) {
    const c = chainAt(n);
    if (!c || counted.has(c.k) || !realChains.has(c.k) || ['join', 'merge', 'end', 'mark', 'meet'].includes(n.kind)) continue;
    counted.add(c.k);
    addFix(n, t('flow.not_wired'), false);
  }
  for (const q of deadLinks(d)) addFix(nodeAt(q), t('flow.link_dead'), true);
  const fixCount = fixes.length + [...gone.values()].reduce((a, keys) => a + keys.size, 0) + (noTrigger ? 1 : 0);
  const fixTitle = new Map<string, string>();
  for (const f of fixes) fixTitle.set(f.key, fixTitle.has(f.key) ? `${fixTitle.get(f.key)} ${f.text}` : f.text);
  for (const keys of gone.values()) for (const k of keys) fixTitle.set(k, t('flow.fix_gone_one'));
  const [fixOpen, setFixOpen] = useState(false);
  /** Chooses the step and brings it to the middle of the canvas. */
  const focusNode = (key: string) => {
    const n = g.nodes.find((x) => x.key === key);
    const el = wrap.current;
    if (!n || !el) return;
    const r = el.getBoundingClientRect();
    setView((v) => ({ ...v, x: r.width / 2 - (n.x + n.w / 2) * v.k, y: r.height / 2 - (n.y + n.h / 2) * v.k }));
    setMany([]);
    setSelWire(null);
    setSel(key);
  };
  /** Device `id` replaced by the one chosen in every saved rule, routine and scene that uses it, and here. */
  const replaceEverywhere = async (id: string) => {
    const tg = await pick<Node>({ kind: 'list', title: t('flow.fix_gone_pick'), items: [...partChoices(undefined, true), ...groupChoices()] });
    if (!tg) return;
    const swap = (v: unknown): unknown => {
      if (Array.isArray(v)) return v.map(swap);
      if (!v || typeof v !== 'object') return v;
      const o = v as Node;
      if (o.device === id) return { ...o, ...tg };
      return Object.fromEntries(Object.entries(o).map(([k, x]) => [k, swap(x)]));
    };
    const uses = (v: unknown): boolean => JSON.stringify(v).includes(`"device":"${id}"`);
    const kinds = ['rules', 'routines', 'scenes'] as const;
    const found: { kind: (typeof kinds)[number]; id: string; doc: unknown }[] = [];
    try {
      for (const k of kinds)
        for (const e of await api.automation(k)) {
          const one = e.document as unknown as Node;
          if (one && uses(one) && one.id !== d.id) found.push({ kind: k, id: one.id as string, doc: one });
        }
    } catch {
      return void toast({ tone: 'warn', text: t('flow.fix_everywhere_failed') });
    }
    if (found.length && !(await confirm({ title: t('flow.fix_everywhere_title', { count: found.length }), text: t('flow.fix_everywhere_text'), yes: t('flow.fix_everywhere_yes') }))) return;
    let saved = 0;
    for (const f of found) {
      try {
        await api.saveAutomation(f.kind, f.id, swap(f.doc));
        saved++;
      } catch {
        // Told below: how many were changed.
      }
    }
    replace(swap(doc.peek()) as typeof d);
    toast({ tone: saved === found.length ? 'ok' : 'warn', text: t('flow.fix_everywhere_done', { count: saved, of: found.length }) });
  };
  /** Every step that used device `id` uses the one chosen instead. */
  const replaceDevice = async (id: string) => {
    const tg = await pick<Node>({ kind: 'list', title: t('flow.fix_gone_pick'), items: [...partChoices(undefined, true), ...groupChoices()] });
    if (!tg) return;
    const walk = (v: unknown): unknown => {
      if (Array.isArray(v)) return v.map(walk);
      if (!v || typeof v !== 'object') return v;
      const o = v as Node;
      if (o.device === id) return { ...o, ...tg };
      return Object.fromEntries(Object.entries(o).map(([k, x]) => [k, walk(x)]));
    };
    replace(walk(doc.peek()) as typeof d);
  };
  const [alert, setAlert] = useState(false);

  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      const el = e.target as HTMLElement | null;
      if (el && (el.closest('input, textarea, select, [contenteditable="true"]') || el.closest('dialog'))) return;
      const mod = e.ctrlKey || e.metaKey;
      if (mod && e.key.toLowerCase() === 'z' && !e.shiftKey) {
        e.preventDefault();
        undo();
      } else if (mod && (e.key.toLowerCase() === 'y' || (e.key.toLowerCase() === 'z' && e.shiftKey))) {
        e.preventDefault();
        redo();
      } else if (e.key === 'Escape') {
        setMany([]);
        setSel(null);
      }
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, []);
  // A place to show, from the list of things to fix: choose the step there and bring it into view.
  const center = (n: GNode) => {
    const el = wrap.current;
    if (!el) return;
    setView((v) => ({ ...v, x: el.clientWidth / 2 - (n.x + n.w / 2) * v.k, y: el.clientHeight / 2 - (n.y + n.h / 2) * v.k }));
  };
  const focusAt = flowFocus.value;
  useEffect(() => {
    if (!focusAt) return;
    const n = nodeAt(focusAt);
    flowFocus.value = null;
    if (!n) return;
    setMany([]);
    setSel(n.key);
    center(n);
  }, [focusAt]);
  // Saving found steps not wired yet: they light up, and the first comes into view.
  const alertNo = flowAlert.value;
  useEffect(() => {
    if (!alertNo) return;
    const first = g.nodes.find((n) => isLoose(n));
    if (!first) return;
    setAlert(true);
    center(first);
    const timer = setTimeout(() => setAlert(false), 4000);
    return () => clearTimeout(timer);
  }, [alertNo]);
  // A phone draws the flow from top to bottom.
  useLayoutEffect(() => {
    const el = wrap.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setVertical(el.clientWidth < 620));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const fit = () => {
    const el = wrap.current;
    if (!el) return;
    // As Node-RED: readable size, from the start of the flow; the rest is a drag or a scroll away.
    const across = vertical ? el.clientWidth / (g.w - g.minX) : el.clientHeight / (g.h - g.minY);
    const k = Math.min(1, Math.max(0.55, across));
    const wide = (g.w - g.minX) * k;
    const x = vertical || wide < el.clientWidth ? (el.clientWidth - wide) / 2 - g.minX * k : 56 - g.minX * k;
    // Below the tools, which take two rows in a narrow canvas.
    const top = (el.querySelector?.<HTMLElement>('.fl-tools')?.offsetHeight ?? 44) + 20;
    setView({ k, x, y: vertical ? top - g.minY * k : (el.clientHeight - (g.h - g.minY) * k) / 2 - g.minY * k + 16 });
  };
  useEffect(fit, [vertical, d.id]);

  // The dry run, played back one step at a time.
  const trace = flowTrace.value;
  const order = (trace?.steps ?? []).map((s) => s.id);
  useEffect(() => {
    if (!trace) return;
    if (flowStill.peek()) return void setShown(Infinity);
    setShown(0);
    let n = 0;
    const timer = setInterval(() => {
      n += 1;
      setShown(n);
      if (n > order.length) clearInterval(timer);
    }, 550);
    return () => clearInterval(timer);
  }, [trace]);
  useEffect(() => void (passPick.value = null), [trace]);
  const resultOf = (step?: Node): StepResult | undefined => {
    if (!trace || !step?.id) return undefined;
    // Inside a repeat whose pass was chosen: how the step went in that pass.
    const pr = passResult(trace, d, step);
    if (pr.inPass) return pr.result;
    if (flowStill.value) {
      // A past run: how many times the step ran, how its last time ended, or that it still waits.
      const all = trace.steps.filter((x) => x.id === step.id);
      const last = all[all.length - 1];
      return last && { ...last, count: all.length, waiting: !last.ended && trace.result === 'running' };
    }
    const i = order.indexOf(step.id as string);
    if (i < 0 || i >= shown) return undefined;
    return trace.steps[i];
  };

  // Moving and zooming: drag the background, the wheel scrolls, Ctrl + wheel or two fingers zoom.
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  const start = useRef<{ x: number; y: number; vx: number; vy: number; dist?: number; k?: number } | null>(null);
  const onDown = (e: PointerEvent) => {
    // The menu, a wire and the steps take their own clicks: only the empty canvas moves the view.
    if ((e.target as Element).closest('.fl-node, .fl-plus, .fl-panel, .fl-tools, .fl-menu, .fl-quick, .fl-wire-hit')) return;
    if (e.button !== 0) return;
    e.preventDefault();
    window.getSelection()?.removeAllRanges();
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    if (e.shiftKey || selecting) {
      const r = wrap.current!.getBoundingClientRect();
      setBox({ x0: e.clientX - r.left, y0: e.clientY - r.top, x1: e.clientX - r.left, y1: e.clientY - r.top });
      return;
    }
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    const ps = [...pointers.current.values()];
    start.current = ps.length === 2 ? { x: (ps[0]!.x + ps[1]!.x) / 2, y: (ps[0]!.y + ps[1]!.y) / 2, vx: view.x, vy: view.y, dist: Math.hypot(ps[0]!.x - ps[1]!.x, ps[0]!.y - ps[1]!.y), k: view.k } : { x: e.clientX, y: e.clientY, vx: view.x, vy: view.y };
  };
  const onMove = (e: PointerEvent) => {
    if (box) {
      const r = wrap.current!.getBoundingClientRect();
      setBox((b) => (b ? { ...b, x1: e.clientX - r.left, y1: e.clientY - r.top } : b));
      return;
    }
    if (!pointers.current.has(e.pointerId) || !start.current) return;
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    const ps = [...pointers.current.values()];
    const s = start.current;
    if (ps.length === 2 && s.dist && s.k) {
      const k = Math.min(2, Math.max(0.25, (s.k * Math.hypot(ps[0]!.x - ps[1]!.x, ps[0]!.y - ps[1]!.y)) / s.dist));
      setView({ k, x: s.vx, y: s.vy });
    } else setView((v) => ({ ...v, x: s.vx + e.clientX - s.x, y: s.vy + e.clientY - s.y }));
  };
  const onUp = (e: PointerEvent) => {
    pointers.current.delete(e.pointerId);
    start.current = null;
    if (box) {
      // Every step inside the box is chosen, with those chosen before.
      const gx0 = (Math.min(box.x0, box.x1) - view.x) / view.k;
      const gx1 = (Math.max(box.x0, box.x1) - view.x) / view.k;
      const gy0 = (Math.min(box.y0, box.y1) - view.y) / view.k;
      const gy1 = (Math.max(box.y0, box.y1) - view.y) / view.k;
      const inside = g.nodes.filter((n) => n.list && n.i !== undefined && n.kind !== 'join' && n.kind !== 'merge' && n.x < gx1 && n.x + n.w > gx0 && n.y < gy1 && n.y + n.h > gy0).map((n) => n.key);
      if (Math.abs(box.x1 - box.x0) + Math.abs(box.y1 - box.y0) > 6) setMany((m) => [...new Set([...m, ...inside])]);
      setBox(null);
      setSel(null);
    }
  };
  const onWheel = (e: WheelEvent) => {
    e.preventDefault();
    if (e.ctrlKey || e.metaKey) {
      const r = wrap.current!.getBoundingClientRect();
      const mx = e.clientX - r.left;
      const my = e.clientY - r.top;
      setView((v) => {
        const k = Math.min(2, Math.max(0.25, v.k * (e.deltaY < 0 ? 1.1 : 0.9)));
        return { k, x: mx - ((mx - v.x) * k) / v.k, y: my - ((my - v.y) * k) / v.k };
      });
    } else setView((v) => ({ ...v, x: v.x - e.deltaX, y: v.y - e.deltaY }));
  };
  const zoom = (f: number) => setView((v) => ({ ...v, k: Math.min(2, Math.max(0.25, v.k * f)) }));

  /** Skips the step at `at` for now, or switches it on again. */
  const toggleOff = (at: Path) => {
    const st = get(doc.peek(), at) as Node | undefined;
    if (st) replace(set(doc.peek(), [...at, 'enabled'], st.enabled === false ? undefined : false));
  };
  const [recent, setRecent] = useState<string[]>(loadRecent);
  const insert = async (list: Path, at: number, kind?: string) => {
    const want = kind === 'if_else' ? 'if' : kind;
    await addSteps(list, at, want);
    const added = get(doc.peek(), [...list, at]) as Node | undefined;
    if (!added || (want && added.do !== want)) return;
    if (kind === 'if_else' && !added.else) replace(set(doc.peek(), [...list, at, 'else'], []));
    const chosen = kind ?? (added.do as string);
    const next = [chosen, ...recent.filter((k) => k !== chosen)].slice(0, 4);
    setRecent(next);
    try {
      localStorage.setItem('homesm.flow.recent', JSON.stringify(next));
    } catch {
      // Not kept: the list lasts while the page is open.
    }
    if (added.do === 'if') {
      setMany([]);
      setSelWire(null);
      setSel(`n:${[...list, at].join('/')}`);
    }
  };
  const picked = g.nodes.find((n) => n.key === sel);

  // The wire nearest the pointer, in the flow's own coordinates; none when the pointer is off the canvas.
  const live = useRef({ view, edges: g.edges, picked, steps: ((d.then as Node[]) ?? []).length, many: [] as string[], sel: null as string | null, nodes: g.nodes, selWire: null as string | null, cutWire: (_e: GEdge) => {}, removePaths: (_p: Path[]) => {}, ruleKey: 'new', spotDrag: false });
  live.current = { ...live.current, view, edges: g.edges, picked, steps: ((d.then as Node[]) ?? []).length, many, sel, nodes: g.nodes, ruleKey, spotDrag: !!drag?.spot };
  // A wire inside the steps being moved, or where they already are, takes nothing.
  const same = (a: Path, b: Path) => a.length === b.length && a.every((x, k) => x === b[k]);
  const within = (path: Path, outer: Path) => path.length > outer.length && same(path.slice(0, outer.length), outer);
  // A step can't go inside itself: the wires inside a moving step take nothing.
  const blocked = (ins: { list: Path; at: number }, mv?: Move) => !!mv && mv.paths.some((q) => same(ins.list, q) || within(ins.list, q));
  const nearest = (cx: number, cy: number, mv?: Move, within = 110): string | null => {
    const el = wrap.current;
    if (!el) return null;
    const r = el.getBoundingClientRect();
    if (cx < r.left || cx > r.right || cy < r.top || cy > r.bottom) return null;
    const { view: v, edges } = live.current;
    const gx = (cx - r.left - v.x) / v.k;
    const gy = (cy - r.top - v.y) / v.k;
    let best: string | null = null;
    let bestD = within;
    for (const e of edges) {
      if (!e.insert || blocked(e.insert, mv)) continue;
      const dd = Math.hypot((e.x1 + e.x2) / 2 - gx, (e.y1 + e.y2) / 2 - gy);
      if (dd < bestD) {
        bestD = dd;
        best = e.key;
      }
    }
    return best;
  };
  // Each moving step is first marked where it is, the steps are put in at the wire (whose path
  // still holds while nothing is taken out), then the marks are taken out.
  const MARK = '__moving';
  const unmark = (v: unknown): unknown =>
    Array.isArray(v) ? v.filter((x) => !(x && typeof x === 'object' && MARK in (x as object))).map(unmark) : v && typeof v === 'object' ? Object.fromEntries(Object.entries(v as object).map(([k, x]) => [k, unmark(x)])) : v;
  const moveSteps = (mv: Move, ins: { list: Path; at: number }) => {
    let next = structuredClone(doc.peek());
    const items = mv.paths.map((q) => get(next, q) as Node);
    for (const q of mv.paths) next = set(next, q, { [MARK]: true });
    items.forEach((it, k) => (next = insertAt(next, ins.list, ins.at + k, it)));
    replace(unmark(next) as typeof next);
    setSel(null);
    setMany([]);
  };
  // Document order: compare paths part by part, numbers as numbers.
  const docOrder = (a: Path, b: Path) => {
    for (let k = 0; k < Math.min(a.length, b.length); k++) {
      if (a[k] === b[k]) continue;
      return typeof a[k] === 'number' && typeof b[k] === 'number' ? (a[k] as number) - (b[k] as number) : String(a[k]).localeCompare(String(b[k]));
    }
    return a.length - b.length;
  };
  const chosenPaths = (keys: string[]) => {
    const ps = keys.map((k) => live.current.nodes.find((n) => n.key === k)).filter((n): n is GNode => !!n && !!n.list && n.i !== undefined).map((n) => [...n.list!, n.i!] as Path);
    // A step inside another chosen one goes with it.
    return ps.filter((q) => !ps.some((o) => within(q, o))).sort(docOrder);
  };
  // Grabbing a step: the steps chosen together when it is one of them; else it and what follows
  // it on its line; with Alt, it alone.
  const grab = (n: GNode, e: PointerEvent) => {
    if (!n.list || n.i === undefined || selecting || e.shiftKey || e.ctrlKey || e.metaKey) return;
    const ca = chainAt(n);
    if (ca && ca.i === 0) {
      const at = toGraph(e.clientX, e.clientY);
      const chain = get(doc.peek(), [LOOSE, ca.k]) as Node;
      setDrag({ loose: { k: ca.k, id: (chain?.id as string) ?? '', dx: at.x - n.x, dy: at.y - (n.y + n.h / 2 - 28) }, x: e.clientX, y: e.clientY, ox: e.clientX, oy: e.clientY, moved: false });
      return;
    }
    // The node, or the nodes chosen together, move on the canvas; what they are in the flow moves only
    // when they are dropped right on a "+".
    const group = many.length > 1 && many.includes(n.key) ? live.current.nodes.filter((x) => many.includes(x.key)) : [n];
    const start: Spots = {};
    for (const x of group) {
      const sid = sidOf(x, doc.peek());
      if (sid) start[sid] = { x: x.x, y: x.y };
    }
    const paths = group.length > 1 ? chosenPaths(many) : [[...n.list, n.i]];
    const first = n.text ?? n.title ?? t('flow.step');
    const short = first.length > 40 ? first.slice(0, 38) + '…' : first;
    const text = paths.length > 1 ? t('flow.and_more', { first: short, count: paths.length - 1 }) : first;
    setDrag({ spot: { start, paths }, move: { paths, text }, x: e.clientX, y: e.clientY, ox: e.clientX, oy: e.clientY, moved: false });
  };
  // Triggers, the condition and the dots move on the canvas only.
  const grabOnly = (n: GNode, e: PointerEvent) => {
    if (selecting || e.shiftKey || e.ctrlKey || e.metaKey) return;
    const sid = sidOf(n, doc.peek());
    if (!sid) return;
    setDrag({ spot: { start: { [sid]: { x: n.x, y: n.y } }, paths: [] }, x: e.clientX, y: e.clientY, ox: e.clientX, oy: e.clientY, moved: false });
  };
  const movingNode = (n: GNode) => {
    const mv = drag?.moved && !drag.spot ? drag.move : undefined;
    return !!mv && !!n.path && mv.paths.some((q) => same(n.path!, q) || within(n.path!, q));
  };
  const clipPaths = (): Path[] => {
    const { many: m, sel: one, nodes } = live.current;
    if (m.length) return chosenPaths(m);
    const n = nodes.find((x) => x.key === one);
    return n?.list && n.i !== undefined ? [[...n.list, n.i]] : [];
  };
  const copy = (cut: boolean): Node[] | null => {
    const paths = clipPaths();
    if (!paths.length) return null;
    const items = paths.map((q) => structuredClone(get(doc.peek(), q) as Node));
    clipboard = items;
    hasClip.value = true;
    if (cut) {
      replace(dropSteps(doc.peek(), paths));
      setMany([]);
      setSel(null);
    }
    return items;
  };
  const paste = (items: Node[] | null) => {
    if (!items?.length) return;
    const paths = clipPaths();
    const last = paths[paths.length - 1];
    const list = last ? last.slice(0, -1) : ['then'];
    const at = last ? (last[last.length - 1] as number) + 1 : ((get(doc.peek(), ['then']) as Node[]) ?? []).length;
    let next = doc.peek();
    items.forEach((it, k) => (next = insertAt(next, list, at + k, withoutIds(structuredClone(it)))));
    replace(fillIds(next));
  };
  // Ctrl/Cmd + C, X and V, handled as keys: the copy is kept here (also across rules while the page
  // is open) and written to the system's clipboard as JSON, as far as the browser lets it.
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      const el = e.target as HTMLElement | null;
      if (el && (el.closest('input, textarea, select, [contenteditable="true"]') || el.closest('dialog'))) return;
      const w = live.current.selWire ? live.current.edges.find((x) => x.key === live.current.selWire) : undefined;
      if (e.key === 'Delete' || e.key === 'Backspace') {
        if (w) {
          e.preventDefault();
          live.current.cutWire(w);
        } else {
          const paths = clipPaths();
          if (paths.length) {
            e.preventDefault();
            live.current.removePaths(paths);
          }
        }
        return;
      }
      if (!(e.ctrlKey || e.metaKey) || e.shiftKey || e.altKey) return;
      const k = e.key.toLowerCase();
      if (k === 'x' && w) {
        e.preventDefault();
        live.current.cutWire(w);
        return;
      }
      if (k === 'c' || k === 'x') {
        const items = copy(k === 'x');
        if (!items) return;
        e.preventDefault();
        void navigator.clipboard?.writeText(JSON.stringify({ homesm_steps: items }, null, 1)).catch(() => undefined);
      } else if (k === 'v' && clipboard) {
        e.preventDefault();
        paste(clipboard);
      }
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, []);
  // A click chooses one step; with Ctrl, Cmd or Shift, or in the Select mode, it adds it to the steps chosen together.
  const choose = (n: GNode, e: MouseEvent) => {
    if ((e.ctrlKey || e.metaKey || e.shiftKey || selecting) && n.list && n.i !== undefined) {
      const base = many.length ? many : sel && g.nodes.find((x) => x.key === sel)?.list ? [sel] : [];
      setMany(base.includes(n.key) ? base.filter((k) => k !== n.key) : [...base, n.key]);
      setSel(null);
      return;
    }
    setMany([]);
    setSel(n.key);
  };
  const toGraph = (cx: number, cy: number) => {
    const r = wrap.current!.getBoundingClientRect();
    const v = live.current.view;
    return { x: (cx - r.left - v.x) / v.k, y: (cy - r.top - v.y) / v.k };
  };
  const inCanvas = (cx: number, cy: number) => {
    const r = wrap.current?.getBoundingClientRect();
    return !!r && cx >= r.left && cx <= r.right && cy >= r.top && cy <= r.bottom;
  };
  // Where a step goes when wired after `a`, or before `b`.
  const after = (a: GNode): { list: Path; at: number } | null => {
    if (a.kind === 'trigger' || a.kind === 'cond') return { list: ['then'], at: 0 };
    if ((a.kind === 'join' || a.kind === 'merge') && a.path) return { list: a.path.slice(0, -1), at: (a.path[a.path.length - 1] as number) + 1 };
    if (a.list && a.i !== undefined && !isLoose(a)) return { list: a.list, at: a.i + 1 };
    return null;
  };
  const before = (b: GNode): { list: Path; at: number } | null => {
    if (b.kind === 'end' && b.list && b.i !== undefined) return { list: b.list, at: b.i };
    if (b.kind === 'end') return { list: ['then'], at: ((get(doc.peek(), ['then']) as Node[]) ?? []).length };
    if (b.list && b.i !== undefined && !isLoose(b)) return { list: b.list, at: b.i };
    return null;
  };
  // A wire: from a step's output (out) or input (in) square; dropped on a step, it says which comes first.
  const [wire, setWire] = useState<{ from: string; dir: 'out' | 'in'; x: number; y: number } | null>(null);
  const wireFrom = wire ? g.nodes.find((n) => n.key === wire.from) : undefined;
  // Whether a wire may go from `a` (first) to `b` (next). A wire only ever adds: it brings a loose
  // step into the flow, or makes a step in the flow also wait for another. It never moves a step
  // and never takes another wire away; to move a step, cut the wire into it or drag it.
  const canWire = (a?: GNode, b?: GNode) => {
    if (!a || !b || a.key === b.key) return false;
    const ca = chainAt(a);
    const cb = chainAt(b);
    const aTail = !!ca && ca.i === chainLen(ca.k) - 1;
    const bHead = !!cb && cb.i === 0;
    if (a.kind === 'fork' && bHead) return true;
    if (bHead && !isLoose(a)) return !!after(a);
    if (aTail && !isLoose(b)) return !!before(b);
    if (aTail && bHead) return ca!.k !== cb!.k;
    if (isLoose(a) || isLoose(b)) return false;
    return !!b.list && b.i !== undefined && linkOk(a, b.list, b.i);
  };
  const wireOk = (n: GNode) => !!wire && (wire.dir === 'out' ? canWire(wireFrom, n) : canWire(n, wireFrom));
  const connect = (a: GNode, b: GNode) => {
    const ca = chainAt(a);
    const cb = chainAt(b);
    refusal.current = null;
    // A loose chain wired from a check: a new option of it, whose condition is asked for at once.
    if (a.kind === 'check' && a.path && cb && cb.i === 0) {
      const p = a.path;
      let next = structuredClone(doc.peek());
      const items = structuredClone(get(next, [LOOSE, cb.k, 'steps']) as Node[]);
      next = set(next, [LOOSE, cb.k], { [MARK]: true });
      const at = ((get(next, [...p, 'branches']) as Node[]) ?? []).length;
      next = insertAt(next, [...p, 'branches'], at, { when: EMPTY, then: items });
      replace(unmark(next) as typeof next);
      void (async () => {
        const c = await askNewCondition();
        if (!c) return;
        replace(set(doc.peek(), [...p, 'branches', at, 'when'], c.expr));
        await afterNewCondition([...p, 'branches', at, 'when'], c.kind);
      })();
      return true;
    }
    // A loose chain wired from a fork: a new path of that fork.
    if (a.kind === 'fork' && cb && cb.i === 0) {
      let next = structuredClone(doc.peek());
      const items = structuredClone(get(next, [LOOSE, cb.k, 'steps']) as Node[]);
      next = set(next, [LOOSE, cb.k], { [MARK]: true });
      next = set(next, [...a.path!, 'branches'], [...((get(next, [...a.path!, 'branches']) as Node[][]) ?? []), items]);
      replace(unmark(next) as typeof next);
      return true;
    }
    // A loose chain wired after a step in the flow: next after it, or, when something follows that
    // step already, a path of its own beside what follows ("at the same time").
    if (cb && cb.i === 0 && !isLoose(a)) {
      const pos = after(a);
      if (!pos) return false;
      const tail = ((get(doc.peek(), pos.list) as Node[]) ?? []).slice(pos.at);
      if (!tail.length) {
        placeChain(cb.k, pos);
        return true;
      }
      let next = structuredClone(doc.peek());
      const steps = structuredClone(get(next, [LOOSE, cb.k, 'steps']) as Node[]);
      // "Stop here" would end the whole rule at once, also what it was put beside.
      if (steps.some((s) => s.do === 'stop')) {
        refusal.current = t('flow.stop_side');
        return false;
      }
      next = set(next, [LOOSE, cb.k], { [MARK]: true });
      const par = { id: newId(next, 'together'), do: 'parallel', branches: [structuredClone(tail), steps] };
      next = set(next, pos.list, [...((get(next, pos.list) as Node[]) ?? []).slice(0, pos.at), par]);
      replace(unmark(next) as typeof next);
      return true;
    }
    // A loose chain wired before a step in the flow: it goes in just before it.
    if (ca && ca.i === chainLen(ca.k) - 1 && !isLoose(b)) {
      const ins = before(b);
      if (!ins) return false;
      placeChain(ca.k, ins);
      return true;
    }
    // One loose chain's end wired to another's start: one chain.
    if (ca && cb && ca.k !== cb.k && ca.i === chainLen(ca.k) - 1 && cb.i === 0) {
      let next = structuredClone(doc.peek());
      const more = get(next, [LOOSE, cb.k, 'steps']) as Node[];
      next = set(next, [LOOSE, ca.k, 'steps'], [...(get(next, [LOOSE, ca.k, 'steps']) as Node[]), ...more]);
      next = set(next, [LOOSE, cb.k], { [MARK]: true });
      replace(unmark(next) as typeof next);
      return true;
    }
    if (isLoose(a) || isLoose(b)) return false;
    // Two steps already in the flow: `b` also waits for `a` ("wait for both"). Nothing moves.
    return !!b.list && b.i !== undefined && makeLink(a, b.list, b.i);
  };
  /** Whether `a` and the place `list[i]` are in different paths of one "at the same time" (at any depth). */
  const sideBySide = (a: GNode, list: Path, i: number) => {
    if (!a.list || a.i === undefined || isLoose(a) || list[0] === LOOSE) return false;
    const ap = [...a.list, a.i];
    const bp = [...list, i];
    let k = 0;
    while (k < ap.length && k < bp.length && ap[k] === bp[k]) k++;
    return k >= 1 && ap[k - 1] === 'branches' && typeof ap[k] === 'number' && typeof bp[k] === 'number' && (get(doc.peek(), ap.slice(0, k - 1)) as Node | undefined)?.do === 'parallel';
  };
  /** Whether step `a` runs only sometimes, seen from `bp`: in an option of a check, in "otherwise",
   * in a reminder, or in the steps for when a wait takes too long or a command fails. */
  const sometimes = (ap: Path, bp: Path) => {
    let k = 0;
    while (k < ap.length && k < bp.length && ap[k] === bp[k]) k++;
    for (let j = k; j < ap.length; j++) {
      const x = ap[j];
      if (x === 'failed' || x === 'timed_out' || x === 'reminder' || x === 'else') return true;
      if (x === 'then' && j >= 2 && ap[j - 2] === 'branches' && (get(doc.peek(), ap.slice(0, j - 2)) as Node | undefined)?.do === 'if') return true;
    }
    return false;
  };
  /** Whether a link from `a` (the last step of its path) into another path of a split that goes on
   * after the first path and stops the others could never be met: once `a` is done, that path is stopped. */
  const doomed = (a: GNode, list: Path, i: number) => {
    if (!a.list || a.i === undefined) return false;
    const ap = [...a.list, a.i];
    const bp = [...list, i];
    let k = 0;
    while (k < ap.length && k < bp.length && ap[k] === bp[k]) k++;
    if (k < 1 || ap[k - 1] !== 'branches') return false;
    const par = get(doc.peek(), ap.slice(0, k - 1)) as Node | undefined;
    if (par?.do !== 'parallel' || par.continue_after !== 1 || par.others !== 'stop') return false;
    const branch = ap.slice(0, k + 1);
    const arr = (get(doc.peek(), branch) as Node[]) ?? [];
    let last = arr.length - 1;
    while (last >= 0 && markOf(arr[last]!)) last--;
    return same(a.list, branch) && a.i === last;
  };
  /** Whether the step at `list[i]` may also wait for `a`: only when they run side by side, `a` always
   * runs, and the wait can be met. Else it already waits for `a`, or `a` waits for it (a loop). */
  const linkOk = (a: GNode, list: Path, i: number) =>
    a.kind !== 'mark' &&
    a.kind !== 'meet' &&
    a.kind !== 'check' &&
    a.kind !== 'join' &&
    a.kind !== 'trigger' &&
    a.kind !== 'cond' &&
    sideBySide(a, list, i) &&
    !!a.path &&
    !sometimes(a.path, [...list, i]) &&
    !doomed(a, list, i);
  // Why the last wire was refused, when `connect` knows better than `whyNot`.
  const refusal = useRef<string | null>(null);
  /** Why a wire from `a` to `b` (or to the place `bp`) cannot be made, in words. */
  const whyNot = (a: GNode, b?: GNode, bp?: Path): string => {
    if (refusal.current) return refusal.current;
    if (a.kind === 'trigger' || a.kind === 'cond') return t('flow.wire_no_trigger');
    const q = b?.path ?? (b?.list && b.i !== undefined ? [...b.list, b.i] : bp);
    if (!a.path || !q || isLoose(a) || q[0] === LOOSE) return t('flow.wire_no');
    const name = (n?: GNode) => {
      const s = (n?.text ?? n?.title ?? t('flow.step')).slice(0, 60);
      return /[“"]/.test(s) ? s : `“${s}”`;
    };
    if (sometimes(a.path, q)) return t('flow.wire_no_sometimes', { step: name(a) });
    if (q.length >= 2 && doomed(a, q.slice(0, -1), q[q.length - 1] as number)) return t('flow.wire_no_race');
    // In the flow's order: `a` first (or `b` inside `a`) means `b` already comes after it.
    let k = 0;
    while (k < a.path.length && k < q.length && a.path[k] === q[k]) k++;
    const first = k === a.path.length ? true : k === q.length ? false : typeof a.path[k] === 'number' && typeof q[k] === 'number' ? (a.path[k] as number) < (q[k] as number) : false;
    return first ? t('flow.wire_no_after', { step: b ? name(b) : t('flow.that_place') }) : t('flow.wire_no');
  };
  /** The step at `list[i]` waits for `a` too: a mark after `a` (after a fork: at the start of its
   * first path, so it is reached when the fork splits), and "wait for both" before that step, at
   * most an hour. */
  const makeLink = (a: GNode, list: Path, i: number) => {
    if (!linkOk(a, list, i)) return false;
    let next = structuredClone(doc.peek());
    const vars = ((next.variables as Node[]) ?? []).slice();
    let n = 1;
    while (vars.some((v) => v.name === `reached_${n}`)) n++;
    const name = `reached_${n}`;
    const title =
      a.kind === 'fork' && a.path
        ? t('flow.mark_title_fork', { paths: andList(((get(next, [...a.path, 'branches']) as Node[][]) ?? []).map((_, j) => pathNumber(a.path!, j))) })
        : t('flow.mark_title', { step: (a.text ?? a.title ?? '').slice(0, 60) });
    vars.push({ name, type: 'boolean', initial: { bool: false }, title });
    next = set(next, ['variables'], vars);
    next = insertAt(next, list, i, { id: newId(next, 'meet'), do: 'wait_until', expr: { op: 'eq', args: [{ var: name }, { bool: true }] }, timeout: 'PT1H' });
    const mark = { id: newId(next, 'mark'), do: 'set', variable: name, value: { bool: true } };
    next = a.kind === 'fork' ? insertAt(next, [...a.path!, 'branches', 0], 0, mark) : insertAt(next, a.list!, a.i! + 1, mark);
    replace(next);
    return true;
  };
  /** Adds a step on link `name`: just before its mark, in a path of its own beside what follows. */
  const addOnLink = (name: string) => {
    let found: Path | null = null;
    const walk = (v: unknown, at: Path): void => {
      if (found) return;
      if (Array.isArray(v)) v.forEach((x, k) => walk(x, [...at, k]));
      else if (v && typeof v === 'object') {
        if (markOf(v as Node) === name) found = at;
        else for (const [k2, x] of Object.entries(v as Node)) walk(x, [...at, k2]);
      }
    };
    walk(doc.peek().then, ['then']);
    if (!found) return;
    const at = found as Path;
    const list = at.slice(0, -1);
    const im = at[at.length - 1] as number;
    const steps = (get(doc.peek(), list) as Node[]) ?? [];
    // Already alone at the end of its own path, or the last step of its list: the step goes just before it.
    if (im === steps.length - 1) return void addSteps(list, im);
    // Else the mark and what comes after it go side by side, so nothing after it waits for the new step.
    const par = { id: newId(doc.peek(), 'link'), do: 'parallel', branches: [steps.slice(im + 1), [steps[im]!]] };
    replace(set(doc.peek(), list, [...steps.slice(0, im), par]));
    void addSteps([...list, im, 'branches', 1], 0);
  };
  /** Deletes a link: its mark, its "wait for both" and its variable. */
  const cutLink = (name: string) => {
    let next = structuredClone(doc.peek());
    const walk = (v: unknown, at: Path): void => {
      if (Array.isArray(v)) v.forEach((x, k) => walk(x, [...at, k]));
      else if (v && typeof v === 'object') {
        const o = v as Node;
        if (markOf(o) === name || meetOf(o) === name) next = set(next, at, { [MARK]: true });
        else for (const [k2, x] of Object.entries(o)) walk(x, [...at, k2]);
      }
    };
    walk(structuredClone(next.then), ['then']);
    next = set(next, ['variables'], ((next.variables as Node[]) ?? []).filter((v) => v.name !== name));
    replace(unmark(next) as typeof next);
  };
  // The pointer is followed from the press itself, so that a quick drag is not missed.
  const startWire = (n: GNode, e: PointerEvent, dir: 'out' | 'in' = 'out') => {
    e.stopPropagation();
    e.preventDefault();
    setWire({ from: n.key, dir, x: e.clientX, y: e.clientY });
    const move = (ev: PointerEvent) => setWire((w) => (w ? { ...w, x: ev.clientX, y: ev.clientY } : w));
    const up = (ev: PointerEvent) => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
      setWire(null);
      const hit = document.elementFromPoint(ev.clientX, ev.clientY) as Element | null;
      const plus = hit?.closest('[data-insert]')?.getAttribute('data-insert');
      if (plus && dir === 'out') {
        const ins = JSON.parse(plus) as { list: Path; at: number };
        const self = live.current.nodes.find((x) => x.key === n.key);
        if (!self) return;
        const sc = chainAt(self);
        if (sc) placeChain(sc.k, ins);
        else if (!makeLink(self, ins.list, ins.at)) toast({ tone: 'warn', text: whyNot(self, undefined, [...ins.list, ins.at]) });
        return;
      }
      const key = hit?.closest('[data-key]')?.getAttribute('data-key');
      if (!key && inCanvas(ev.clientX, ev.clientY) && !hit?.closest('.fl-panel, .fl-tools, .fl-menu, .fl-quick')) {
        const x = ev.clientX;
        const y = ev.clientY;
        const pos = dir === 'out' ? after(n) : null;
        const goesBeside = !!pos && ((get(doc.peek(), pos.list) as Node[]) ?? []).slice(pos.at).length > 0;
        openQuick(x, y, dir === 'out' ? t('flow.next_title') : t('flow.before_title'), (kind) => void addWired(n.key, dir, kind, x, y), goesBeside ? ['stop'] : undefined);
        return;
      }
      if (!key || key === n.key) return;
      const nodes = live.current.nodes;
      const here = nodes.find((x) => x.key === n.key);
      const there = nodes.find((x) => x.key === key);
      if (!here || !there) return;
      const ok = dir === 'out' ? connect(here, there) : connect(there, here);
      if (!ok) toast({ tone: 'warn', text: dir === 'out' ? whyNot(here, there) : whyNot(there, here) });
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
  };
  const chainLen = (k: number) => ((get(doc.peek(), [LOOSE, k, 'steps']) as Node[]) ?? []).length;
  /** Loose chain k goes into the flow at `ins`, and is no longer loose. */
  const placeChain = (k: number, ins: { list: Path; at: number }) => {
    let next = structuredClone(doc.peek());
    const steps = structuredClone(get(next, [LOOSE, k, 'steps']) as Node[]);
    next = set(next, [LOOSE, k], { [MARK]: true });
    steps.forEach((st, x) => (next = insertAt(next, ins.list, ins.at + x, st)));
    replace(unmark(next) as typeof next);
  };
  // A wire chosen, to delete it.
  const [selWire, setSelWire] = useState<string | null>(null);
  /** Deletes a wire: what it led to comes loose, as a chain that keeps its own wires. */
  const cutWire = (e: GEdge) => {
    setSelWire(null);
    if (e.key.startsWith('link:')) return void cutLink(e.key.slice(5));
    if (!e.insert) return void toast({ tone: 'warn', text: t(e.key.startsWith('tw:') ? 'flow.cut_trigger' : 'flow.cut_no') });
    const { list, at } = e.insert;
    const doc0 = doc.peek();
    const steps = (get(doc0, list) as Node[]) ?? [];
    if (at >= steps.length) return void toast({ tone: 'warn', text: t('flow.cut_end') });
    let next = structuredClone(doc0);
    const tail = structuredClone(steps.slice(at));
    const L = list.length;
    const parPath = L >= 3 && list[L - 2] === 'branches' ? list.slice(0, -2) : null;
    if (at === 0 && parPath && (get(next, parPath) as Node | undefined)?.do === 'parallel') {
      // The wire into a path: the whole path comes loose; a split left with one path is none.
      const rest = (get(next, [...parPath, 'branches']) as Node[][]).filter((_, x) => x !== list[L - 1]);
      if (rest.length === 1) {
        const parent = parPath.slice(0, -1);
        const idx = parPath[parPath.length - 1] as number;
        const arr = get(next, parent) as Node[];
        next = set(next, parent, [...arr.slice(0, idx), ...rest[0]!, ...arr.slice(idx + 1)]);
      } else next = set(next, [...parPath, 'branches'], rest);
    } else next = set(next, list, steps.slice(0, at));
    const id = newId(next, 'chain');
    const loose = Array.isArray(get(next, [LOOSE])) ? (get(next, [LOOSE]) as Node[]) : [];
    next = set(next, [LOOSE], [...loose, { do: '__chain', id, steps: tail }]);
    // It goes clear of the flow (below it; beside it on a phone), under where it was, not on its wires.
    const first = live.current.nodes.find((x) => x.path && same(x.path, [...list, at]));
    const all = live.current.nodes;
    const spot = vertical ? { x: Math.max(...all.map((x) => x.x + x.w)) + 40, y: first?.y ?? 0 } : { x: first?.x ?? 0, y: Math.max(...all.map((x) => x.y + x.h)) + 40 };
    loosePos.value = { ...loosePos.value, [id]: spot };
    replace(fillIds(next));
  };
  const [varsOpen, setVarsOpen] = useState(false);
  // "Pretend values": what this try reads instead of what the devices report now.
  const [pretendOpen, setPretendOpen] = useState(false);
  const [pretend, setPretend] = useState<Record<string, string>>({});
  const [pretendMode, setPretendMode] = useState('');
  const reads = readsOf(d);
  const mode = readsMode(d);
  const tryPretend = () => {
    const list = reads
      .map((r) => ({ r, v: pretend[`${r.device}/${r.part}/${r.capability}/${r.value}`] }))
      .filter((x) => x.v !== undefined && x.v.trim() !== '')
      .map((x) => ({ value: x.r, data: dataOf(x.v!) }));
    closePast();
    const steps = pretendedSteps(d);
    onTry?.({ pretend: list, ...(steps.length ? { pretend_steps: steps } : {}), ...(mode && pretendMode ? { pretend_home_mode: pretendMode } : {}) });
  };
  // Past runs, as the hub keeps them (its last 20 per rule), shown on the flow.
  const [past, setPast] = useState<{ list: Trace[]; i: number } | null>(null);
  const showPast = (list: Trace[], i: number) => {
    flowStill.value = true;
    setPast({ list, i });
    flowTrace.value = list[i] ?? null;
  };
  const openPast = async () => {
    if (!runs) return;
    try {
      const list = (await runs()).filter((x) => !x.replay);
      if (!list.length) return void toast({ tone: 'info', text: t('flow.no_runs') });
      showPast(list, 0);
    } catch {
      toast({ tone: 'warn', text: t('flow.runs_failed') });
    }
  };
  const closePast = () => {
    setPast(null);
    flowStill.value = false;
    flowTrace.value = null;
  };
  // What a trigger does while a run is still going on (the rule's mode).
  const modeKind = (((d.mode as Node | undefined)?.kind as string | undefined) ?? 'ignore') as 'ignore' | 'restart' | 'queue' | 'parallel';
  const chooseMode = async () => {
    const kinds = ['ignore', 'restart', 'queue', 'parallel'] as const;
    const v = await pick<string>({ kind: 'list', title: t('ed.mode'), current: modeKind, items: kinds.map((k) => ({ label: t(`ed.mode_${k}` as Key), sub: t(`ed.mode_${k}_hint` as Key), data: k })) });
    if (!v || v === modeKind) return;
    const old = (d.mode as Node | undefined) ?? {};
    replace(set(doc.peek(), ['mode'], v === 'ignore' && !old.max ? undefined : { ...old, kind: v }));
  };
  const chooseCooldown = async () => {
    const v = await pick<string>({ kind: 'duration', title: t('ed.cooldown'), value: (d.cooldown as string | undefined) ?? 'PT10M', more: { label: t('ed.cooldown_none'), run: () => replace(set(doc.peek(), ['cooldown'], undefined)) } });
    if (v) replace(set(doc.peek(), ['cooldown'], v === 'PT0S' ? undefined : v));
  };
  // "What happens next?": the picker opened in place, from a "+", a wire let go on the canvas, or a
  // double-click on it.
  const [quick, setQuick] = useState<QuickReq | null>(null);
  const openQuick = (cx: number, cy: number, title: string, onPick: (kind: string) => void, omit?: string[]) => {
    const r = wrap.current!.getBoundingClientRect();
    const x = Math.max(8, Math.min(cx - r.left, r.width - 320));
    const y = Math.max(8, Math.min(cy - r.top, r.height - 380));
    setMenu(null);
    setQuick({ x, y, title, onPick, omit });
  };
  /** A new step at a point of the canvas, wired to node `fromKey` as a wire from its out (or into its in) would be. */
  const addWired = async (fromKey: string, dir: 'out' | 'in', kind: string, cx: number, cy: number) => {
    const k = await putLoose(kind, cx, cy);
    await new Promise((r) => setTimeout(r, 60));
    const nodes = live.current.nodes;
    const fresh = nodes.find((x) => x.path && same(x.path, [LOOSE, k, 'steps', 0]));
    const here = nodes.find((x) => x.key === fromKey);
    if (!fresh || !here) return;
    const ok = dir === 'out' ? connect(here, fresh) : connect(fresh, here);
    if (ok) return;
    toast({ tone: 'warn', text: dir === 'out' ? whyNot(here, fresh) : whyNot(fresh, here) });
    // The new step is not left lying about.
    replace(tidyLinks(set(doc.peek(), [LOOSE, k, 'steps'], [])));
  };
  // The menu a right-click opens, on a wire or a step.
  const [menu, setMenu] = useState<{ x: number; y: number; items: { label: string; run: () => void; danger?: boolean }[] } | null>(null);
  const openMenu = (ev: MouseEvent, items: { label: string; run: () => void; danger?: boolean }[]) => {
    ev.preventDefault();
    ev.stopPropagation();
    const r = wrap.current!.getBoundingClientRect();
    setMenu({ x: ev.clientX - r.left, y: ev.clientY - r.top, items });
  };
  const removePaths = (paths: Path[]) => {
    if (!paths.length) return;
    const count = paths.reduce((a, q) => a + stepCount(get(doc.peek(), q)), 0);
    replace(dropSteps(doc.peek(), paths));
    setMany([]);
    setSel(null);
    // More than one step gone at once (a split, a repeat, steps chosen together): say so, with Undo.
    if (count > 1) toast({ tone: 'ok', text: t('flow.deleted_n', { count }), actions: [{ label: t('common.undo'), run: undo }], ttl: 8000 });
  };
  live.current.selWire = selWire;
  live.current.cutWire = cutWire;
  live.current.removePaths = removePaths;
  // A step dropped away from the wires stays where it was put, not wired yet.
  const putLoose = async (kind: string, cx: number, cy: number) => {
    const at = toGraph(cx, cy);
    const list = Array.isArray(get(doc.peek(), [LOOSE])) ? (get(doc.peek(), [LOOSE]) as Node[]) : [];
    const k = list.length;
    const id = newId(doc.peek(), 'chain');
    replace(set(doc.peek(), [LOOSE], [...list, { do: '__chain', id, steps: [] }]));
    loosePos.value = { ...loosePos.value, [id]: { x: at.x - NW / 2, y: at.y - 28 } };
    await insert([LOOSE, k, 'steps'], 0, kind);
    return k;
  };
  // Dragging works with a mouse and a finger alike; a press that does not move is a tap.
  const dragging = drag !== null;
  useEffect(() => {
    if (!dragging) return;
    const move = (e: PointerEvent) => {
      let mv: Move | undefined;
      setDrag((x) => {
        mv = x?.move;
        if (x?.loose?.id) {
          const at = toGraph(e.clientX, e.clientY);
          loosePos.value = { ...loosePos.value, [x.loose.id]: { x: at.x - x.loose.dx, y: at.y - x.loose.dy } };
        }
        if (x?.spot && (x.moved || Math.hypot(e.clientX - x.ox, e.clientY - x.oy) > 5)) {
          const k = live.current.view.k;
          const dx = (e.clientX - x.ox) / k;
          const dy = (e.clientY - x.oy) / k;
          const key = live.current.ruleKey;
          const now = { ...(spots.value[key] ?? {}) };
          for (const [sid, at] of Object.entries(x.spot.start)) now[sid] = { x: at.x + dx, y: at.y + dy };
          saveSpots({ ...spots.value, [key]: now });
        }
        return x ? { ...x, x: e.clientX, y: e.clientY, moved: x.moved || Math.hypot(e.clientX - x.ox, e.clientY - x.oy) > 5 } : x;
      });
      setTarget(nearest(e.clientX, e.clientY, mv, live.current.spotDrag ? 24 : 110));
    };
    const up = (e: PointerEvent) => {
      setDrag((x) => {
        const at = nearest(e.clientX, e.clientY, x?.move);
        if (x?.loose) {
          const edge = live.current.edges.find((w) => w.key === at);
          if (x.moved && edge?.insert) placeChain(x.loose.k, edge.insert);
          return null;
        }
        if (x?.spot) {
          // Dropped right on a "+": it moves there in the flow, and the automatic layout places it.
          const tight = nearest(e.clientX, e.clientY, x.move, 24);
          const edge = live.current.edges.find((w) => w.key === tight);
          if (x.moved && edge?.insert && x.spot.paths.length && x.move) {
            const key = live.current.ruleKey;
            const now = { ...(spots.value[key] ?? {}) };
            for (const sid of Object.keys(x.spot.start)) delete now[sid];
            saveSpots({ ...spots.value, [key]: now });
            moveSteps(x.move, edge.insert);
          }
          return null;
        }
        if (x?.move) {
          const edge = live.current.edges.find((w) => w.key === at);
          if (x.moved && edge?.insert) moveSteps(x.move, edge.insert);
          return null;
        }
        if (x?.kind) {
          const edge = live.current.edges.find((w) => w.key === at);
          if (x.moved && edge?.insert) void insert(edge.insert.list, edge.insert.at, x.kind!);
          else if (x.moved && inCanvas(e.clientX, e.clientY)) void putLoose(x.kind!, e.clientX, e.clientY);
          else if (!x.moved) {
            // A tap: after the chosen node, or at the end of the flow.
            const pk = live.current.picked;
            if (pk?.list && pk.i !== undefined) void insert(pk.list, pk.i + 1, x.kind);
            else void insert(['then'], live.current.steps, x.kind!);
          }
        }
        return null;
      });
      setTarget(null);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
    return () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
    };
  }, [dragging]);

  // The palette: found by words, in groups a person can close.
  const [find, setFind] = useState('');
  const [shut, setShut] = useState<Record<string, boolean>>(loadShut);
  const toggleGroup = (key: string) => {
    const next = { ...shut, [key]: !shut[key] };
    setShut(next);
    try {
      localStorage.setItem('homesm.flow.palette', JSON.stringify(next));
    } catch {
      // Not kept: the groups stay as they are while the page is open.
    }
  };
  const q = find.trim().toLowerCase();
  const matches = (k: PaletteKind) => `${t(k.label)} ${kindWords(k.kind)}`.toLowerCase().includes(q);
  const recentGroup = { key: 'flow.group_recent' as Key, kinds: recent.map((r) => paletteKinds().find((k) => k.kind === r)!).filter(Boolean) };
  const shownGroups = (q ? paletteGroups() : [recentGroup, ...paletteGroups()])
    .map((g) => ({ ...g, kinds: !q || t(g.key).toLowerCase().includes(q) ? g.kinds : g.kinds.filter(matches) }))
    .filter((g) => g.kinds.length > 0);
  const found = q ? shownGroups.flatMap((g) => g.kinds) : [];
  /** Where the palette adds: after the step chosen, or at the end of the flow. */
  const addSpot = (): [Path, number] => (picked?.list && picked.i !== undefined ? [picked.list, picked.i + 1] : [['then'], ((d.then as Node[]) ?? []).length]);
  const used = usedTargets(d);
  const pieces = PIECES.filter((x) => !q || `${t(x.label)} ${t(x.help)}`.toLowerCase().includes(q));
  const extraItem = (key: string, icon: IconName, label: string, help: string, run: () => void) => (
    <div
      key={key}
      title={help}
      class="fl-item"
      role="button"
      tabIndex={0}
      onClick={run}
      onKeyDown={(e) => {
        if (e.key !== 'Enter' && e.key !== ' ') return;
        e.preventDefault();
        run();
      }}
    >
      <Icon name={icon} size={16} />
      <span>{label}</span>
    </div>
  );
  const extraGroup = (key: Key, items: ComponentChildren) => {
    const open = !!q || !shut[key];
    return (
      <section key={key} class="fl-pal-group">
        <button type="button" class="fl-pal-head" aria-expanded={open} onClick={() => !q && toggleGroup(key)}>
          <Icon name={open ? 'down' : 'right'} size={14} />
          <span>{t(key)}</span>
        </button>
        {open && items}
      </section>
    );
  };
  /** A step of this kind after the step chosen, or at the end of the flow. */
  const addKind = (kind: string) => {
    if (picked?.list && picked.i !== undefined) void insert(picked.list, picked.i + 1, kind);
    else void insert(['then'], ((d.then as Node[]) ?? []).length, kind);
  };
  const paletteItem = (k: PaletteKind) => (
    <div
      key={k.kind}
      title={kindHelp(k.kind)}
      class="fl-item"
      role="button"
      tabIndex={0}
      onPointerDown={(e) => {
        e.preventDefault();
        setDrag({ kind: k.kind, x: e.clientX, y: e.clientY, ox: e.clientX, oy: e.clientY, moved: false });
      }}
      onKeyDown={(e) => {
        if (e.key !== 'Enter' && e.key !== ' ') return;
        e.preventDefault();
        addKind(k.kind);
      }}
    >
      <Icon name={STEP_ICON[k.kind] ?? 'dot'} size={16} />
      <span>{t(k.label)}</span>
    </div>
  );

  // The tools over the canvas. In a narrow one, a phone's, two always show: what is left to fix, without which a rule
  // does not run, and "Try it now", what one comes to the flow for after each change; and what is on, to be turned off.
  // "Ready", which the page's head says too, comes first where there is room, then Undo and Redo; the others are behind
  // "More" (kit/fit.tsx).
  const tools = (): FitPart[] => {
    const tried = onTry ? pretendedSteps(d) : [];
    const vars = ((d.variables as Node[] | undefined) ?? []).length;
    /** A tool with its words, the same in the row and in the menu. */
    const tool = (id: string, icon: IconName, text: string, run: () => void, of: { on?: boolean; hint?: string; keep?: 2 } = {}): FitPart => ({
      id,
      keep: of.keep,
      row: (
        <button type="button" class={cx('fl-select', of.on && 'is-on')} aria-pressed={of.on} onClick={run} title={of.hint}>
          <Icon name={icon} size={14} />
          {text}
        </button>
      ),
      more: [{ icon, text, run, on: of.on }],
    });
    /** Tools that stand together in the row as icons; in the menu each has its words, and it stays open for the next press. */
    const group = (id: string, lines: (MenuLine & { hint?: string })[], keep?: 1, mid?: ComponentChildren): FitPart => ({
      id,
      keep,
      row: (
        <span class="fl-zoom">
          {lines.map((x, k) => (
            <Fragment key={x.icon}>
              {k === 1 && mid}
              <button type="button" class="icon-btn" aria-label={x.text} title={x.hint} onClick={x.run} disabled={x.disabled}>
                <Icon name={x.icon} size={16} />
              </button>
            </Fragment>
          ))}
        </span>
      ),
      more: lines,
    });
    const go = () => {
      closePast();
      onTry?.(tried.length ? { pretend_steps: tried } : undefined);
    };
    return [
      {
        id: 'fix',
        keep: fixCount ? 2 : 1,
        row: (
          <button type="button" class={cx('fl-select', 'fl-fix-btn', fixCount ? 'has-fix' : 'is-ready')} aria-expanded={fixOpen} onClick={() => fixCount && setFixOpen((o) => !o)}>
            <Icon name={fixCount ? 'warn' : 'check'} size={14} />
            {fixCount ? t('flow.fix_count', { count: fixCount }) : t('flow.ready')}
          </button>
        ),
        more: [],
      },
      ...(onTry
        ? [
            {
              id: 'try',
              keep: 2 as const,
              row: (
                <Button size="sm" variant="primary" icon="play" onClick={go}>
                  {t('flow.try')}
                </Button>
              ),
              more: [],
            },
          ]
        : []),
      ...(tried.length
        ? [
            {
              id: 'outcomes',
              keep: 2 as const,
              row: (
                <button type="button" class="fl-select is-on" onClick={() => (pretendSteps.value = {})} title={t('flow.outcomes_clear')}>
                  <Icon name="sliders" size={14} />
                  {t('flow.outcomes_pretended', { count: tried.length })}
                  <Icon name="x" size={12} />
                </button>
              ),
              more: [],
            },
          ]
        : []),
      tool('variables', 'hash', t('ed.variables_title') + (vars ? ` (${vars})` : ''), () => setVarsOpen((o) => !o), { on: varsOpen, hint: t('ed.variables_empty') }),
      ...(onTry ? [tool('pretend', 'sliders', t('flow.pretend'), () => setPretendOpen((o) => !o), { on: pretendOpen, hint: t('flow.pretend_hint') })] : []),
      ...(runs ? [tool('past', 'history', t('flow.past_runs'), () => (past ? closePast() : void openPast()), { on: !!past, hint: t('flow.past_runs_hint') })] : []),
      group(
        'undo',
        [
          { icon: 'undo', text: t('common.undo'), hint: t('flow.undo_keys'), run: undo, disabled: !canUndo.value, stay: true },
          { icon: 'redo', text: t('flow.redo'), hint: t('flow.redo_keys'), run: redo, disabled: !canRedo.value, stay: true },
        ],
        1,
      ),
      ...(hasClip.value ? [tool('paste', 'copy', t('flow.paste'), () => paste(clipboard), { hint: t('flow.paste_hint') })] : []),
      ...(tidied
        ? [tool('untidy', 'undo', t('flow.untidy'), untidy, { hint: t('flow.untidy_hint') })]
        : hasSpots
          ? [tool('tidy', 'grid', t('flow.tidy'), tidy, { hint: t('flow.tidy_hint') })]
          : []),
      tool('select', 'check', t('flow.select'), () => setSelecting((x) => !x), { on: selecting, keep: selecting ? 2 : undefined, hint: t('flow.select_hint') }),
      group(
        'zoom',
        [
          { icon: 'minus', text: t('flow.zoom_out'), run: () => zoom(0.85), stay: true },
          { icon: 'plus', text: t('flow.zoom_in'), run: () => zoom(1.15), stay: true },
          { icon: 'grid', text: t('flow.fit'), hint: t('flow.fit'), run: fit },
        ],
        undefined,
        <span class="fl-zoom-k num">{Math.round(view.k * 100)}%</span>,
      ),
    ];
  };
  return (
    <div class="flow">
      <aside class="fl-palette" aria-label={t('flow.palette')}>
        <div class="fl-find">
          <Icon name="search" size={14} />
          <input
            class="input"
            type="search"
            placeholder={t('flow.find_step')}
            aria-label={t('flow.find_step')}
            value={find}
            onInput={(e) => setFind(e.currentTarget.value)}
            onKeyDown={(e) => {
              // Enter adds the first step found, as a tap on it would.
              if (e.key !== 'Enter' || !found[0]) return;
              e.preventDefault();
              addKind(found[0].kind);
            }}
          />
        </div>
        <details class="fl-help">
          <summary>{t('flow.help_title')}</summary>
          <p class="muted small">{t('flow.palette_hint')}</p>
        </details>
        {!q && used.length > 0 && extraGroup('flow.group_in_rule', used.map((u) => extraItem(JSON.stringify(u.target), 'bolt', u.label, t('flow.in_rule_hint', { name: u.label }), () => void addForTarget(...addSpot(), u.target))))}
        {shownGroups.map((g) => {
          const open = !!q || !shut[g.key];
          return (
            <section key={g.key} class="fl-pal-group">
              <button type="button" class="fl-pal-head" aria-expanded={open} onClick={() => !q && toggleGroup(g.key)}>
                <Icon name={open ? 'down' : 'right'} size={14} />
                <span>{t(g.key)}</span>
              </button>
              {open && g.kinds.map(paletteItem)}
            </section>
          );
        })}
        {pieces.length > 0 && extraGroup('flow.group_pieces', pieces.map((x) => extraItem(`piece-${x.id}`, 'layers', t(x.label), t(x.help), () => void addPiece(...addSpot(), x.id))))}
        {q && !found.length && !pieces.length && <p class="muted small">{t('flow.find_none', { q: find.trim() })}</p>}
      </aside>
      <div
        class={cx('fl-canvas', drag?.moved && 'is-dragging')}
        ref={wrap}
        onPointerDown={onDown}
        onPointerMove={onMove}
        onPointerUp={onUp}
        onPointerCancel={onUp}
        onWheel={onWheel}
        onClick={(e) => {
          if ((e.target as Element).closest('.fl-menu, .fl-quick')) return;
          setMenu(null);
          if (!(e.target as Element).closest('.fl-plus')) setQuick(null);
          if (!(e.target as Element).closest('.fl-wire-hit')) setSelWire(null);
          if (!(e.target as Element).closest('.fl-node, .fl-panel, .fl-plus, .fl-tools, .fl-wire-hit')) setSel(null);
        }}
        onContextMenu={(e) => {
          if (!(e.target as Element).closest('.fl-node, .fl-wire-hit')) e.preventDefault();
        }}
        onDblClick={(e) => {
          if ((e.target as Element).closest('.fl-node, .fl-plus, .fl-panel, .fl-tools, .fl-menu, .fl-quick, .fl-wire-hit')) return;
          const x = e.clientX;
          const y = e.clientY;
          openQuick(x, y, t('flow.add_title'), (kind) => void putLoose(kind, x, y));
        }}
      >
        <svg class="fl-svg" width="100%" height="100%">
          <defs>
            <pattern id="fl-grid" width={20 * view.k} height={20 * view.k} patternUnits="userSpaceOnUse" x={view.x} y={view.y}>
              <circle cx={1} cy={1} r={1} class="fl-grid-dot" />
            </pattern>
          </defs>
          <rect width="100%" height="100%" fill="url(#fl-grid)" />
          <g transform={`translate(${view.x},${view.y}) scale(${view.k})`}>
            <FrameBoxes d={d} nodes={g.nodes.filter((n) => n.kind !== 'group' && n.kind !== 'loose')} />
            {g.nodes
              .filter((n) => n.kind === 'group')
              .map((n) => (
                <rect key={n.key} class={cx('fl-group', n.step?.enabled === false && 'is-off', sel === n.key && 'is-sel', movingNode(n) && 'is-moving')} x={n.x} y={n.y} width={n.w} height={n.h} rx={14} />
              ))}
            {(
              <foreignObject x={g.addAt.x} y={vertical ? g.addAt.y : g.addAt.y - 20} width={NW} height={40}>
                <button type="button" class={cx('fl-add-trigger', !((d.when as Node[]) ?? []).length && 'is-first')} onClick={() => void addTrigger()}>
                  <Icon name="plus" size={14} />
                  {((d.when as Node[]) ?? []).length ? t('ed.add_trigger_or') : t('ed.add_trigger')}
                </button>
              </foreignObject>
            )}
            {((d.when as Node[]) ?? []).length > 0 && (
              <foreignObject x={g.addAt.x} y={vertical ? g.addAt.y + 44 : g.addAt.y + 24} width={NW + 60} height={92}>
                <button type="button" class="fl-mode" title={t(`ed.mode_${modeKind}_hint` as Key)} onClick={() => void chooseMode()}>
                  <span class="fl-mode-q">{t('ed.mode')}:</span> {t(`ed.mode_${modeKind}` as Key)}
                </button>
                <button type="button" class="fl-mode" title={t('ed.cooldown_hint')} onClick={() => void chooseCooldown()}>
                  <span class="fl-mode-q">{t('ed.cooldown')}:</span> {d.cooldown ? isoText(d.cooldown as string, 'long') : t('ed.cooldown_none')}
                </button>
              </foreignObject>
            )}
            {g.edges.map((e) => {
              const lit = trace && e.insert && shown > 0;
              return (
                <g key={e.key}>
                  <path class={cx('fl-wire', e.tone && `tone-${e.tone}`, lit && 'is-lit', target === e.key && 'is-target', selWire === e.key && 'is-sel')} d={curve(e, vertical)} />
                  <path
                    class="fl-wire-hit"
                    d={curve(e, vertical)}
                    onClick={(ev) => {
                      ev.stopPropagation();
                      setSel(null);
                      setMany([]);
                      setSelWire(e.key);
                    }}
                    onContextMenu={(ev) => {
                      setSelWire(e.key);
                      openMenu(ev as unknown as MouseEvent, [
                        { label: t('flow.delete_wire'), run: () => cutWire(e), danger: true },
                        ...(e.insert ? [{ label: t('flow.add_here'), run: () => openQuick((ev as unknown as MouseEvent).clientX, (ev as unknown as MouseEvent).clientY, plusTitle(d, e.insert!), (kind) => void insert(e.insert!.list, e.insert!.at, kind)) }] : []),
                      ]);
                    }}
                  />
                  {e.label && (
                    <foreignObject x={vertical ? e.x2 + 8 : e.x2 - 150} y={vertical ? e.y2 - 44 : e.y2 - 37} width={140} height={22}>
                      {e.owner ? (
                        <button
                          type="button"
                          class={cx('fl-label', 'is-open', e.tone && `tone-${e.tone}`)}
                          title={e.label}
                          onClick={(ev) => {
                            ev.stopPropagation();
                            setMany([]);
                            setSelWire(null);
                            setSel(e.owner!);
                          }}
                        >
                          {e.label}
                        </button>
                      ) : (
                        <div class={cx('fl-label', e.tone && `tone-${e.tone}`)} title={e.label}>
                          {e.label}
                        </div>
                      )}
                    </foreignObject>
                  )}
                </g>
              );
            })}
            {wire && wireFrom && (() => {
              const to = toGraph(wire.x, wire.y);
              const y = wireFrom.y + wireFrom.h / 2;
              const e = wire.dir === 'out' ? { key: 'drawing', x1: wireFrom.x + wireFrom.w, y1: y, x2: to.x, y2: to.y } : { key: 'drawing', x1: to.x, y1: to.y, x2: wireFrom.x, y2: y };
              return <path class="fl-wire is-drawing" d={curve(e, false)} />;
            })()}
            {g.nodes
              .filter((n) => n.kind !== 'group')
              .map((n) => (
                <FlowNode
                  key={n.step?.id ? `s:${n.step.id as string}:${n.kind}` : n.key}
                  still={(!!drag?.loose && chainAt(n)?.k === drag.loose.k) || (!!drag?.spot && !!sidOf(n, d) && sidOf(n, d)! in drag.spot.start)}
                  loose={isLoose(n)}
                  head={chainAt(n)?.i === 0}
                  onMenu={
                    n.list && n.i !== undefined
                      ? (ev) =>
                          openMenu(ev, [
                            { label: t('flow.copy'), run: () => { setSel(n.key); setMany([]); live.current.sel = n.key; live.current.many = []; void copy(false); } },
                            { label: t('flow.cut'), run: () => { setSel(n.key); setMany([]); live.current.sel = n.key; live.current.many = []; void copy(true); } },
                            { label: t('flow.add_after'), run: () => void addSteps(n.list!, n.i! + 1) },
                            ...(n.step && n.kind !== 'mark' && n.kind !== 'meet' ? [{ label: t(n.step.enabled === false ? 'ed.menu_on' : 'ed.menu_off'), run: () => toggleOff([...n.list!, n.i!]) }] : []),
                            { label: t('flow.remove'), run: () => removePaths(many.includes(n.key) ? chosenPaths(many) : [[...n.list!, n.i!]]), danger: true },
                          ])
                      : undefined
                  }
                  onWireIn={n.kind !== 'trigger' && n.kind !== 'cond' && n.kind !== 'empty' && n.kind !== 'fork' && n.kind !== 'check' ? (e) => startWire(n, e, 'in') : undefined}
                  n={n}
                  sel={sel === n.key || many.includes(n.key)}
                  moving={movingNode(n)}
                  issue={issues.has(n.key) || fixTitle.has(n.key)}
                  issueText={fixTitle.get(n.key)}
                  alert={alert && isLoose(n)}
                  wireOk={wireOk(n)}
                  result={resultOf(n.step)}
                  dim={!!past && !!n.step && !resultOf(n.step)}
                  vertical={vertical}
                  onSel={(e) => choose(n, e)}
                  onGrab={n.list && n.i !== undefined && n.kind !== 'end' ? (e) => grab(n, e) : (e) => grabOnly(n, e)}
                  onWire={n.kind !== 'end' && n.kind !== 'empty' && n.kind !== 'fork' && n.kind !== 'check' ? (e) => startWire(n, e, 'out') : undefined}
                />
              ))}
            {g.nodes
              .filter((n) => n.kind === 'group')
              .map((n) => (
                <foreignObject key={`h${n.key}`} x={n.x + 10} y={n.y + 8} width={Math.max(NW, n.w - 20)} height={48}>
                  <button type="button" class={cx('fl-group-head', 'fl-node', many.includes(n.key) && 'is-many')} onClick={(e) => choose(n, e as unknown as MouseEvent)} onPointerDown={(e) => grab(n, e as unknown as PointerEvent)}>
                    <Icon name="refresh" size={14} />
                    <span>{n.text}</span>
                  </button>
                </foreignObject>
              ))}
            {g.edges
              .filter((e) => e.key.startsWith('link:'))
              .map((e) => {
                const mx = (e.x1 + e.x2) / 2;
                const my = (e.y1 + e.y2) / 2;
                return (
                  <foreignObject key={`lp${e.key}`} x={mx - 13} y={my - 13} width={26} height={26}>
                    <button type="button" class="fl-plus is-link" title={t('flow.add_on_link')} aria-label={t('flow.add_on_link')} onClick={() => addOnLink(e.key.slice(5))}>
                      <Icon name="plus" size={14} />
                    </button>
                  </foreignObject>
                );
              })}
            {g.edges
              .filter((e) => e.insert)
              .map((e) => {
                // A wire with a label (a path's name, an option's condition): its "+" just before
                // where it ends, under the label, clear of the other wires fanning out.
                const end = !!e.label && !vertical;
                const mx = end ? e.x2 - 20 : (e.x1 + e.x2) / 2;
                const my = end ? e.y2 : (e.y1 + e.y2) / 2;
                return (
                  <foreignObject key={`p${e.key}`} x={mx - 13} y={my - 13} width={26} height={26}>
                    <button
                      type="button"
                      data-insert={JSON.stringify(e.insert)}
                      class={cx('fl-plus', target === e.key && 'is-target', wire?.dir === 'out' && wireFrom && ((chainAt(wireFrom) && chainAt(wireFrom)!.i === chainLen(chainAt(wireFrom)!.k) - 1) || linkOk(wireFrom, e.insert!.list, e.insert!.at)) && 'is-wire-ok')}
                      title={plusTitle(d, e.insert!)}
                      aria-label={plusTitle(d, e.insert!)}
                      onClick={(ev) => openQuick(ev.clientX, ev.clientY, plusTitle(d, e.insert!), (kind) => void insert(e.insert!.list, e.insert!.at, kind))}
                    >
                      <Icon name="plus" size={14} />
                    </button>
                  </foreignObject>
                );
              })}
          </g>
        </svg>
        <div class="fl-tools">
          <FitRow parts={tools()} all={!vertical} button="fl-select" />
        </div>
        {drag?.moved && (
          <div class={cx('fl-ghost', drag.move && 'is-move')} style={{ left: `${drag.x + 12}px`, top: `${drag.y + 12}px` }}>
            <Icon name={drag.move ? 'move' : (STEP_ICON[drag.kind ?? ''] ?? 'dot')} size={14} />
            <span>{drag.move ? drag.move.text : t(STEP_KINDS.find((k) => k.kind === drag.kind)?.label ?? 'flow.step')}</span>
          </div>
        )}
        {box && <div class="fl-box-select" style={{ left: `${Math.min(box.x0, box.x1)}px`, top: `${Math.min(box.y0, box.y1)}px`, width: `${Math.abs(box.x1 - box.x0)}px`, height: `${Math.abs(box.y1 - box.y0)}px` }} />}
        {many.length > 0 && (
          <div class="fl-panel" role="dialog" aria-label={t('flow.chosen', { count: many.length })}>
            <div class="fl-panel-head">
              <span class="fl-panel-title">{t('flow.chosen', { count: many.length })}</span>
              <button type="button" class="icon-btn" aria-label={t('common.close')} onClick={() => setMany([])}>
                <Icon name="x" size={16} />
              </button>
            </div>
            <p class="muted small">{t('flow.chosen_hint')}</p>
            <div class="fl-panel-actions">
              <Button
                size="sm"
                variant="quiet"
                icon="trash"
                onClick={() => {
                  let next = structuredClone(doc.peek());
                  for (const q of chosenPaths(many)) next = set(next, q, { [MARK]: true });
                  replace(unmark(next) as typeof next);
                  setMany([]);
                }}
              >
                {t('flow.remove_them')}
              </Button>
              <Button size="sm" icon="copy" onClick={() => copy(false)}>
                {t('flow.copy')}
              </Button>
              <Button size="sm" onClick={() => copy(true)}>
                {t('flow.cut')}
              </Button>
              <Button size="sm" variant="quiet" onClick={() => setMany([])}>
                {t('flow.clear_choice')}
              </Button>
            </div>
          </div>
        )}
        {menu && (
          <div class="fl-menu" role="menu" style={{ left: `${menu.x}px`, top: `${menu.y}px` }}>
            {menu.items.map((it, k) => (
              <button
                type="button"
                role="menuitem"
                key={k}
                class={cx('fl-menu-item', it.danger && 'is-danger')}
                onClick={() => {
                  setMenu(null);
                  it.run();
                }}
              >
                {it.label}
              </button>
            ))}
          </div>
        )}
        {quick && <QuickAdd req={quick} recent={recent} onClose={() => setQuick(null)} />}
        {varsOpen && (
          <div class="fl-fixes" role="dialog" aria-label={t('ed.variables_title')}>
            <div class="fl-panel-head">
              <span class="fl-panel-title">{t('ed.variables_title')}</span>
              <button type="button" class="icon-btn" aria-label={t('common.close')} onClick={() => setVarsOpen(false)}>
                <Icon name="x" size={16} />
              </button>
            </div>
            <Variables />
          </div>
        )}
        {pretendOpen && (
          <div class="fl-fixes" role="dialog" aria-label={t('flow.pretend_title')}>
            <div class="fl-panel-head">
              <span class="fl-panel-title">{t('flow.pretend_title')}</span>
              <button type="button" class="icon-btn" aria-label={t('common.close')} onClick={() => setPretendOpen(false)}>
                <Icon name="x" size={16} />
              </button>
            </div>
            <p class="muted small">{t('flow.pretend_text')}</p>
            {reads.length === 0 && !mode && <p class="muted small">{t('flow.pretend_none')}</p>}
            {mode && <ModePick value={pretendMode} onPick={setPretendMode} class="fl-pretend" />}
            {reads.map((r) => {
              const k = `${r.device}/${r.part}/${r.capability}/${r.value}`;
              return (
                <label class="fl-pretend" key={k}>
                  <span class="fl-fix-text">{refName(r)}</span>
                  <input class="input" value={pretend[k] ?? ''} placeholder={t('flow.pretend_as_is')} onInput={(e) => setPretend({ ...pretend, [k]: e.currentTarget.value })} />
                </label>
              );
            })}
            <div>
              <Button size="sm" variant="primary" icon="play" onClick={tryPretend}>
                {t('flow.pretend_try')}
              </Button>
            </div>
          </div>
        )}
        {past && past.list[past.i] && (
          <div class="fl-runbar" role="group" aria-label={t('flow.past_runs')}>
            <button type="button" class="icon-btn" disabled={past.i >= past.list.length - 1} aria-label={t('flow.run_older')} title={t('flow.run_older')} onClick={() => showPast(past.list, past.i + 1)}>
              <Icon name="left" size={16} />
            </button>
            <span class="fl-runbar-text">
              <b>{dateTime(past.list[past.i]!.started)}</b> · {t(`result.${past.list[past.i]!.result}` as Key)}
              {past.list[past.i]!.dry ? ` · ${t('run.dry')}` : ''}
              {past.list[past.i]!.condition?.result === false ? ` · ${t('run.cond_failed')}` : ''}
              <span class="muted"> ({past.i + 1} / {past.list.length})</span>
            </span>
            <button type="button" class="icon-btn" disabled={past.i === 0} aria-label={t('flow.run_newer')} title={t('flow.run_newer')} onClick={() => showPast(past.list, past.i - 1)}>
              <Icon name="right" size={16} />
            </button>
            <button type="button" class="icon-btn" aria-label={t('common.close')} onClick={closePast}>
              <Icon name="x" size={16} />
            </button>
          </div>
        )}
        {fixOpen && fixCount > 0 && (
          <div class="fl-fixes" role="dialog" aria-label={t('flow.fix_title')}>
            <div class="fl-panel-head">
              <span class="fl-panel-title">{t('flow.fix_title')}</span>
              <button type="button" class="icon-btn" aria-label={t('common.close')} onClick={() => setFixOpen(false)}>
                <Icon name="x" size={16} />
              </button>
            </div>
            {noTrigger && (
              <div class="fl-fix is-fail">
                <Icon name="warn" size={14} />
                <span class="fl-fix-body">
                  <span class="fl-fix-text">{t('flow.fix_no_trigger')}</span>
                  <span class="fl-fix-actions">
                    <button type="button" class="fl-choice" onClick={() => void addTrigger()}>
                      {t('ed.add_trigger')}
                    </button>
                  </span>
                </span>
              </div>
            )}
            {[...gone].map(([id, keys]) => (
              <div class="fl-fix is-fail" key={`gone-${id}`}>
                <Icon name="warn" size={14} />
                <span class="fl-fix-body">
                  <span class="fl-fix-text">{t('flow.fix_gone', { count: keys.size })}</span>
                  <span class="fl-fix-actions">
                    <button type="button" class="fl-choice" onClick={() => void replaceDevice(id)}>
                      {t('flow.fix_gone_replace')}
                    </button>
                    <button type="button" class="fl-choice" onClick={() => void replaceEverywhere(id)}>
                      {t('flow.fix_gone_everywhere')}
                    </button>
                    <button type="button" class="fl-choice" onClick={() => focusNode([...keys][0]!)}>
                      {t('flow.fix_show')}
                    </button>
                  </span>
                </span>
              </div>
            ))}
            {fixes.map((f) => (
              <button type="button" class={cx('fl-fix', f.fail && 'is-fail')} key={`${f.key}-${f.text}`} onClick={() => focusNode(f.key)}>
                <Icon name="warn" size={14} />
                <span class="fl-fix-body">
                  <span class="fl-fix-what">{f.what}</span>
                  <span class="fl-fix-text">{f.text}</span>
                </span>
              </button>
            ))}
            <p class="muted small">{t('flow.fix_levels')}</p>
          </div>
        )}
        {picked && (
          <Inspector
            n={picked}
            result={resultOf(picked.step)}
            onClose={() => setSel(null)}
            onRemoved={() => setSel(null)}
            onCopy={() => copy(false)}
            onTryFrom={onTry && picked.step?.id && !isLoose(picked) ? () => (closePast(), onTry({ from: picked.step!.id as string })) : undefined}
          />
        )}
      </div>
    </div>
  );
}

function FlowNode({ n, sel, moving, issue, issueText, dim, alert, wireOk, still, loose, head, result, vertical, onSel, onGrab, onWire, onWireIn, onMenu }: { n: GNode; sel: boolean; issueText?: string; dim?: boolean; vertical?: boolean; moving?: boolean; issue?: boolean; alert?: boolean; wireOk?: boolean; still?: boolean; loose?: boolean; head?: boolean; result?: StepResult; onSel: (e: MouseEvent) => void; onGrab?: (e: PointerEvent) => void; onWire?: (e: PointerEvent) => void; onWireIn?: (e: PointerEvent) => void; onMenu?: (e: MouseEvent) => void }) {
  const tone = toneOf(result?.result);
  const place = { transform: `translate(${n.x}px, ${n.y}px)` };
  if (n.kind === 'fork' || n.kind === 'join' || n.kind === 'check' || n.kind === 'merge' || n.kind === 'end' || n.kind === 'empty' || n.kind === 'mark' || n.kind === 'meet') {
    const r = n.w / 2;
    return (
      <g class={cx('fl-pos', still && 'is-still')} style={place}>
      <g data-key={n.key} class={cx('fl-node', 'fl-dot', `k-${n.kind}`, n.step?.enabled === false && 'is-off', dim && 'is-notrun', sel && 'is-sel', moving && 'is-moving', wireOk && 'is-wire-ok', tone && `res-${tone}`)} onClick={(e) => onSel(e as unknown as MouseEvent)} onPointerDown={onGrab ? (e) => onGrab(e as unknown as PointerEvent) : undefined} role="button" tabIndex={0} aria-label={n.title || n.kind}>
        {n.kind === 'check' ? (
          <rect x={0 + 3} y={0 + 3} width={n.w - 6} height={n.h - 6} rx={4} transform={`rotate(45 ${0 + r} ${0 + r})`} />
        ) : (
          <circle cx={0 + r} cy={0 + r} r={n.kind === 'merge' ? r / 2.4 : n.kind === 'empty' ? r / 2.2 : r} />
        )}
        {n.icon && (
          <foreignObject x={0 + r - 8} y={0 + r - 8} width={16} height={16} pointer-events="none">
            <div class="fl-dot-icon">
              <Icon name={n.icon} size={14} />
            </div>
          </foreignObject>
        )}
        {n.kind === 'meet' && n.step && (
          <foreignObject x={vertical ? -276 : -125} y={vertical ? 5 : -38} width={280} height={20} pointer-events="none">
            <div class={cx('fl-meet-tag', vertical && 'is-side')}>
              <span class="fl-label tone-fork">
                {n.either ? t('flow.join_tag_either') : t('flow.join_tag_both')} · {t('flow.tag_max', { limit: isoText(n.step.timeout as string, 'short') })}
                {n.step.on_timeout === 'stop' ? ` · ${t('flow.tag_then_stop')}` : ''}
              </span>
            </div>
          </foreignObject>
        )}
        {n.kind === 'join' && n.step?.continue_after !== undefined && (
          <foreignObject x={-48} y={-26} width={126} height={20} pointer-events="none">
            <div class="fl-label tone-fork fl-join-tag">
              {(n.step.continue_after as number) === 1 ? t('flow.join_tag_first') : t('flow.join_tag_n', { n: n.step.continue_after as number, count: ((n.step.branches as Node[][]) ?? []).length })}
              {n.step.others === 'stop' ? ` · ${t('flow.join_tag_stop')}` : ''}
            </div>
          </foreignObject>
        )}
        {n.kind === 'end' && (
          <foreignObject x={0 + r - 7} y={0 + r - 7} width={14} height={14} pointer-events="none">
            <div class="fl-dot-icon">
              <Icon name="check" size={13} />
            </div>
          </foreignObject>
        )}
      </g>
      </g>
    );
  }
  return (
    <g class={cx('fl-pos', still && 'is-still')} style={place}>
    <foreignObject x={0 - 14} y={0 - 12} width={n.w + 28} height={n.h + 12 + (result ? 26 : 0)} class="fl-fo">
      <button
        type="button"
        data-key={n.key}
        class={cx('fl-node', 'fl-box', `k-${n.kind}`, n.step?.enabled === false && 'is-off', dim && 'is-notrun', loose && 'is-loose', sel && 'is-sel', moving && 'is-moving', issue && 'has-issue', alert && 'is-alert', wireOk && 'is-wire-ok', tone && `res-${tone}`)}
        onContextMenu={onMenu ? (e) => onMenu(e as unknown as MouseEvent) : undefined}
        style={{ height: `${n.h}px`, width: `${n.w}px`, marginInlineStart: '14px', marginBlockStart: '12px' }}
        onClick={(e) => onSel(e as unknown as MouseEvent)}
        onPointerDown={onGrab ? (e) => onGrab(e as unknown as PointerEvent) : undefined}
      >
        <span class="fl-port fl-port-in" aria-hidden="true" title={t('flow.wire_hint')} onPointerDown={onWireIn ? (e) => onWireIn(e as unknown as PointerEvent) : undefined} />
        <span class="fl-box-icon">
          <Icon name={n.icon ?? 'dot'} size={14} />
        </span>
        <span class="fl-box-text">{n.text}</span>
        <span class="fl-port fl-port-out" aria-hidden="true" title={t('flow.wire_hint')} onPointerDown={onWire ? (e) => onWire(e as unknown as PointerEvent) : undefined} />
        {loose && head && <span class="fl-loose-tag">{t('flow.not_wired')}</span>}
        {typeof n.step?.note === 'string' && (
          <span class="fl-note" title={n.step.note} aria-label={n.step.note}>
            <Icon name="pencil" size={11} />
          </span>
        )}
        {issue && !loose && (
          <span class="fl-issue" aria-label={issueText ?? t('flow.to_fix')} title={issueText ?? t('flow.to_fix')}>
            <Icon name="warn" size={12} />
          </span>
        )}
      </button>
      {result && (
        <div class={cx('fl-status', `res-${result.waiting ? 'warn' : tone}`)}>
          <span class="fl-status-dot" />
          {(result.count ?? 0) > 1 ? `×${result.count} · ` : ''}
          {result.waiting ? t('flow.run_waiting', { since: dateTime(result.started) }) : hiddenNote(result.note) ? t('run.message_hidden') : result.note ? String(result.note).slice(0, 60) : stepResult(result.result)}
        </div>
      )}
    </foreignObject>
    </g>
  );
}

/** The chosen node's sentence, editable as in the other views, and what can be done with it. */
function Inspector({ n, result, onClose, onRemoved, onCopy, onTryFrom }: { n: GNode; result?: Trace['steps'][number]; onClose: () => void; onRemoved: () => void; onCopy: () => void; onTryFrom?: () => void }) {
  const d = doc.value;
  let title = '';
  let body: ComponentChildren = null;
  const p = n.path;
  if (n.kind === 'trigger' && p) {
    title = t('flow.when');
    body = <Sentence parts={triggerParts(get(d, p), p)} />;
  } else if (n.kind === 'cond') {
    title = t('flow.only_if');
    body = <Sentence parts={condParts(d.if, ['if'])} />;
  } else if (n.kind === 'check' && p) {
    const s = get(d, p) as Node;
    const opts = (s.branches as Node[]) ?? [];
    title = t('flow.check');
    const addOption = async () => {
      const at = ((get(doc.peek(), [...p, 'branches']) as Node[]) ?? []).length;
      replace(insertAt(doc.peek(), [...p, 'branches'], at, { when: EMPTY, then: [] }));
      const c = await askNewCondition();
      if (!c) return;
      replace(set(doc.peek(), [...p, 'branches', at, 'when'], c.expr));
      await afterNewCondition([...p, 'branches', at, 'when'], c.kind);
    };
    const setFirst = async (j: number) => {
      const c = await askNewCondition();
      if (!c) return;
      replace(set(doc.peek(), [...p, 'branches', j, 'when'], c.expr));
      await afterNewCondition([...p, 'branches', j, 'when'], c.kind);
    };
    body = (
      <div class="stack-sm">
        <p class="muted small">{t('flow.check_text')}</p>
        {opts.map((b, j) => (
          <div class="fl-check-opt" key={j}>
            <div class="fl-check-head">
              <span class="fl-label tone-check">{j === 0 ? t('flow.check_if') : t('flow.check_else_if')}</span>
              {opts.length > 1 && (
                <span class="fl-check-tools">
                  <button type="button" class="icon-btn" disabled={j === 0} title={t('flow.check_up')} aria-label={t('flow.check_up')} onClick={() => replace(moveIn(doc.peek(), [...p, 'branches'], j, j - 1))}>
                    <Icon name="up" size={14} />
                  </button>
                  <button type="button" class="icon-btn" disabled={j === opts.length - 1} title={t('flow.check_down')} aria-label={t('flow.check_down')} onClick={() => replace(moveIn(doc.peek(), [...p, 'branches'], j, j + 1))}>
                    <Icon name="down" size={14} />
                  </button>
                  <button type="button" class="icon-btn" title={t('flow.check_remove')} aria-label={t('flow.check_remove')} onClick={() => replace(tidyLinks(removeAt(doc.peek(), [...p, 'branches'], j)))}>
                    <Icon name="trash" size={14} />
                  </button>
                </span>
              )}
            </div>
            {isEmpty(b.when) ? (
              <Button size="sm" icon="filter" onClick={() => void setFirst(j)}>
                {t('flow.check_choose')}
              </Button>
            ) : (
              <Conditions p={[...p, 'branches', j, 'when']} empty={t('ed.choose')} />
            )}
          </div>
        ))}
        <div>
          <Button size="sm" icon="plus" onClick={() => void addOption()}>
            {t('ed.menu_else_if')}
          </Button>
        </div>
        <p class="muted small">{s.else ? t('flow.check_else_on') : t('flow.check_else_off')}</p>
        <div>
          {s.else ? (
            <Button size="sm" variant="quiet" icon="trash" onClick={() => replace(set(doc.peek(), [...p, 'else'], undefined))}>
              {t('flow.check_else_remove')}
            </Button>
          ) : (
            <Button size="sm" icon="plus" onClick={() => replace(set(doc.peek(), [...p, 'else'], []))}>
              {t('ed.menu_else')}
            </Button>
          )}
        </div>
      </div>
    );
  } else if (p && (n.kind === 'step' || n.kind === 'loose' || n.kind === 'fork' || n.kind === 'group')) {
    const s = get(d, p) as Node;
    title = n.kind === 'fork' ? t('ed.parallel') : t('flow.step');
    body = (
      <>
        <Sentence parts={stepParts(s, p)} />
        {typeof s.note === 'string' && <p class="ecard-note muted small">{s.note}</p>}
        <div>
          <button
            type="button"
            class="fl-choice"
            onClick={async () => {
              const v = await pick<string>({ kind: 'text', title: t('ed.note_title'), value: (s.note as string | undefined) ?? '', multiline: true });
              if (v !== undefined) replace(set(doc.peek(), [...p, 'note'], v.trim() ? v.trim().slice(0, 500) : undefined));
            }}
          >
            {s.note ? t('ed.menu_edit_note') : t('ed.menu_note')}
          </button>
        </div>
      </>
    );
  } else if (n.kind === 'meet' && n.list && n.i !== undefined) {
    // "Either": what comes before the meeting point in this path and the wait for the other path run
    // at the same time, and the first one done goes on; "both": one after the other again.
    const L = n.list;
    const parPath = L.length >= 3 && L[L.length - 2] === 'branches' ? L.slice(0, -2) : null;
    const par = parPath ? (get(d, parPath) as Node | undefined) : undefined;
    const either = !!par && par.do === 'parallel' && par.continue_after === 1 && (par.branches as Node[][]).length === 2 && L[L.length - 1] === 1 && (par.branches as Node[][])[1]!.length === 1;
    const toEither = () => {
      const list = (get(doc.peek(), L) as Node[]) ?? [];
      const i = n.i!;
      const wrapped = { id: newId(doc.peek(), 'either'), do: 'parallel', continue_after: 1, others: 'stop', branches: [list.slice(0, i), [list[i]!]] };
      replace(set(doc.peek(), L, [wrapped, ...list.slice(i + 1)]));
      onClose();
    };
    const toBoth = () => {
      if (!parPath || !par) return;
      const parent = parPath.slice(0, -1);
      const idx = parPath[parPath.length - 1] as number;
      const arr = (get(doc.peek(), parent) as Node[]) ?? [];
      const [head, wait] = par.branches as Node[][];
      replace(set(doc.peek(), parent, [...arr.slice(0, idx), ...head!, ...wait!, ...arr.slice(idx + 1)]));
      onClose();
    };
    title = either ? t('flow.meet_either') : t('flow.meet');
    // The wait's limit, and what happens when it is reached.
    const wait = get(d, n.path!) as Node;
    const limit = isoText(wait.timeout as string, 'long');
    const setLimit = async () => {
      const v = await pick<string>({ kind: 'duration', title: t('flow.meet_limit'), value: (wait.timeout as string) ?? 'PT1H' });
      if (v) replace(set(doc.peek(), [...n.path!, 'timeout'], v));
    };
    body = (
      <div class="stack-sm">
        <p class="muted small">{either ? t('flow.meet_either_text') : t('flow.meet_text')}</p>
        <p class="muted small">{t('flow.meet_go_on')}</p>
        <div class="fl-choices">
          <button type="button" class={cx('fl-choice', !either && 'is-on')} onClick={() => either && toBoth()}>
            {t('flow.meet_both_choice')}
          </button>
          <button type="button" class={cx('fl-choice', either && 'is-on')} onClick={() => !either && toEither()}>
            {t('flow.meet_either_choice')}
          </button>
        </div>
        <p class="muted small">{t('flow.meet_limit')}</p>
        <div class="fl-choices">
          <button type="button" class="fl-choice is-on" onClick={() => void setLimit()}>
            {limit}
          </button>
        </div>
        <p class="muted small">{t('flow.meet_limit_from')}</p>
        <p class="muted small">{t('flow.meet_late')}</p>
        <div class="fl-choices">
          <button type="button" class={cx('fl-choice', wait.on_timeout !== 'stop' && 'is-on')} onClick={() => replace(set(doc.peek(), [...n.path!, 'on_timeout'], undefined))}>
            {t('flow.meet_late_go')}
          </button>
          <button type="button" class={cx('fl-choice', wait.on_timeout === 'stop' && 'is-on')} onClick={() => replace(set(doc.peek(), [...n.path!, 'on_timeout'], 'stop'))}>
            {t('flow.meet_late_stop')}
          </button>
        </div>
        {wait.on_timeout === 'stop' && <p class="muted small">{t('flow.meet_late_stop_note')}</p>}
      </div>
    );
  } else if (n.kind === 'meet' || n.kind === 'mark') {
    title = n.kind === 'meet' ? t('flow.meet') : t('flow.mark');
    body = <p class="muted small">{n.kind === 'meet' ? t('flow.meet_text') : t('flow.mark_text')}</p>;
  } else if (n.kind === 'join' && p) {
    const par = get(d, p) as Node;
    const count = ((par.branches as Node[][]) ?? []).length;
    const after = (par.continue_after as number | undefined) ?? count;
    const setAfter = (v: number) => {
      let next = set(doc.peek(), [...p, 'continue_after'], v >= count ? undefined : v);
      if (v >= count) next = set(next, [...p, 'others'], undefined);
      replace(next);
    };
    title = after >= count ? t('flow.join_all') : after === 1 ? t('flow.join_first_title') : t('flow.join_n_title', { n: after });
    body = (
      <div class="stack-sm">
        <p class="muted small">{t('flow.join_go_on')}</p>
        <div class="fl-choices">
          <button type="button" class={cx('fl-choice', after >= count && 'is-on')} onClick={() => setAfter(count)}>
            {t('flow.join_every')}
          </button>
          <button type="button" class={cx('fl-choice', after === 1 && 'is-on')} onClick={() => setAfter(1)}>
            {t('flow.join_first')}
          </button>
          {Array.from({ length: Math.max(0, count - 2) }, (_, k) => k + 2).map((v) => (
            <button type="button" key={v} class={cx('fl-choice', after === v && 'is-on')} onClick={() => setAfter(v)}>
              {t('flow.join_n', { n: v, count })}
            </button>
          ))}
        </div>
        {after < count && (
          <>
            <p class="muted small">{t('flow.join_others')}</p>
            <div class="fl-choices">
              <button type="button" class={cx('fl-choice', par.others !== 'stop' && 'is-on')} onClick={() => replace(set(doc.peek(), [...p, 'others'], undefined))}>
                {t('flow.join_finish')}
              </button>
              <button type="button" class={cx('fl-choice', par.others === 'stop' && 'is-on')} onClick={() => replace(set(doc.peek(), [...p, 'others'], 'stop'))}>
                {t('flow.join_stop')}
              </button>
            </div>
          </>
        )}
      </div>
    );
  } else if (n.kind === 'end') {
    title = t('flow.end');
    body = <p class="muted small">{t('flow.end_text')}</p>;
  } else if (n.kind === 'empty') {
    title = t('flow.empty');
    body = <p class="muted small">{t('flow.empty_text')}</p>;
  } else return null;
  const canEdit = n.list && n.i !== undefined;
  const remove = () => {
    if (!n.list || n.i === undefined) return;
    replace(dropSteps(doc.peek(), [[...n.list, n.i]]));
    onRemoved();
  };
  // "At the same time" from here: this step becomes the first of two paths.
  const fork = () => {
    if (!n.list || n.i === undefined || !p) return;
    const s = get(doc.peek(), p) as Node;
    const par = { id: newId(doc.peek(), 'together'), do: 'parallel', branches: [[s], []] };
    replace(set(doc.peek(), p, par));
    onClose();
  };
  const removeTrigger = () => {
    if (!p) return;
    replace(removeAt(doc.peek(), ['when'], p[1] as number));
    onRemoved();
  };
  return (
    <div class="fl-panel" role="dialog" aria-label={title}>
      <div class="fl-panel-head">
        <span class="fl-panel-title">{title}</span>
        <button type="button" class="icon-btn" aria-label={t('common.close')} onClick={onClose}>
          <Icon name="x" size={16} />
        </button>
      </div>
      <div class="fl-panel-body">{body}</div>
      {n.step && n.kind === 'group' && n.step.do === 'repeat' && flowTrace.value && <PassPicker repeat={n.step} passes={passesOf(flowTrace.value, n.step).length} />}
      {n.step && (n.kind === 'step' || n.kind === 'loose') && <OutcomePick step={n.step} />}
      {canEdit && n.step && n.kind !== 'mark' && n.kind !== 'meet' && n.path?.[0] !== LOOSE && <FrameControls step={n.step} />}
      {result && (
        <p class={cx('fl-panel-result', `res-${toneOf(result.result)}`)}>
          {t('flow.last_try')}: {hiddenNote(result.note) ? t('run.message_hidden') : result.note ? String(result.note) : stepResult(result.result)}
        </p>
      )}
      <div class="fl-panel-actions">
        {canEdit && n.kind === 'step' && p && (n.step?.do === 'wait_until' || n.step?.do === 'wait_for') && (
          <>
            {Array.isArray(n.step.timed_out) ? (
              !(n.step.timed_out as Node[]).length && (
                <Button size="sm" variant="quiet" icon="minus" onClick={() => replace(set(doc.peek(), [...p, 'timed_out'], undefined))}>
                  {t('ed.menu_no_timed_out')}
                </Button>
              )
            ) : (
              <Button size="sm" icon="clock" onClick={() => replace(set(doc.peek(), [...p, 'timed_out'], []))}>
                {t('ed.menu_timed_out')}
              </Button>
            )}
            {n.step.reminder ? (
              !((n.step.reminder as Node).steps as Node[]).length && (
                <Button size="sm" variant="quiet" icon="minus" onClick={() => replace(set(doc.peek(), [...p, 'reminder'], undefined))}>
                  {t('ed.menu_no_reminder')}
                </Button>
              )
            ) : (
              <Button
                size="sm"
                icon="bell"
                onClick={async () => {
                  const v = await pick<string>({ kind: 'duration', title: t('ed.reminder_after'), value: 'PT10M' });
                  if (v) replace(set(doc.peek(), [...p, 'reminder'], { after: v, steps: [] }));
                }}
              >
                {t('ed.menu_reminder')}
              </Button>
            )}
            <Button size="sm" variant="quiet" icon={n.step.on_timeout === 'stop' ? 'play' : 'stop'} onClick={() => replace(set(doc.peek(), [...p, 'on_timeout'], n.step!.on_timeout === 'stop' ? undefined : 'stop'))}>
              {t(n.step.on_timeout === 'stop' ? 'ed.menu_timeout_continue' : 'ed.menu_timeout_stop')}
            </Button>
          </>
        )}
        {canEdit && n.kind === 'step' && p && n.step?.do === 'send_message' && (
          <>
            {/* The message's options, as its card's menu has them; its steps for when it writes nothing. */}
            <Button size="sm" icon="more" onClick={() => void openMenu(t('ed.card_menu'), messageMenu(n.step!, p))}>
              {t('ed.card_menu')}
            </Button>
            {Array.isArray(n.step.failed) ? (
              !(n.step.failed as Node[]).length && (
                <Button size="sm" variant="quiet" icon="minus" onClick={() => replace(set(doc.peek(), [...p, 'failed'], undefined))}>
                  {t('ed.menu_no_failed')}
                </Button>
              )
            ) : (
              <Button size="sm" icon="warn" onClick={() => replace(set(doc.peek(), [...p, 'failed'], []))}>
                {t('ed.menu_msg_failed')}
              </Button>
            )}
          </>
        )}
        {onTryFrom && (
          <Button size="sm" icon="play" onClick={onTryFrom} title={t('flow.try_from_hint')}>
            {t('flow.try_from')}
          </Button>
        )}
        {canEdit && n.kind === 'step' && (
          <>
            <Button size="sm" icon="plus" onClick={() => void addSteps(n.list!, n.i! + 1)}>
              {t('flow.add_after')}
            </Button>
            <Button size="sm" icon="cards" onClick={fork}>
              {t('flow.fork')}
            </Button>
            <Button size="sm" icon="copy" onClick={onCopy} title={t('flow.copy_keys')}>
              {t('flow.copy')}
            </Button>
          </>
        )}
        {n.kind === 'fork' && p && (
          <Button size="sm" icon="plus" onClick={() => replace(insertAt(doc.peek(), [...p, 'branches'], ((get(doc.peek(), [...p, 'branches']) as Node[]) ?? []).length, []))}>
            {t('ed.menu_branch')}
          </Button>
        )}
        {canEdit && n.path?.[0] === LOOSE && <p class="muted small">{t('flow.loose_hint')}</p>}
        {canEdit && p && (n.kind === 'step' || n.kind === 'loose' || n.kind === 'fork' || n.kind === 'check' || n.kind === 'group') && (
          <Button size="sm" variant="quiet" icon={get(d, p)?.enabled === false ? 'play' : 'pause'} onClick={() => replace(set(doc.peek(), [...p, 'enabled'], get(doc.peek(), p)?.enabled === false ? undefined : false))}>
            {t(get(d, p)?.enabled === false ? 'ed.menu_on' : 'ed.menu_off')}
          </Button>
        )}
        {canEdit && (n.kind === 'step' || n.kind === 'loose' || n.kind === 'fork' || n.kind === 'check' || n.kind === 'group') && (
          <Button size="sm" variant="quiet" icon="trash" onClick={remove}>
            {t('flow.remove')}
          </Button>
        )}
        {n.kind === 'trigger' && (d.when as Node[]).length > 1 && (
          <Button size="sm" variant="quiet" icon="trash" onClick={removeTrigger}>
            {t('flow.remove')}
          </Button>
        )}
      </div>
    </div>
  );
}

/** "Try it now" in the Flow view: a dry run, played on the flow once its trace is in. */
export async function tryFlow(type: AutomationType, id: string, opts: TryOpts = {}) {
  flowStill.value = false;
  flowTrace.value = null;
  try {
    const op = await api.run(type, id, { dry: true, ...opts });
    const fetchTrace = async () => {
      const list = await api.traces(type, id);
      flowTrace.value = list.find((x) => x.dry) ?? list[0] ?? null;
    };
    if (op.ended) return void fetchTrace();
    const off = onOperation((o) => {
      if (o.id !== op.id || !o.ended) return;
      off();
      void fetchTrace();
    });
    setTimeout(() => {
      off();
      void fetchTrace();
    }, 4000);
  } catch (e) {
    toast({ tone: 'warn', text: errorText(e) });
  }
}
