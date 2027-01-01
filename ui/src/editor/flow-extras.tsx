// Parts of the Flow view kept apart from flow.tsx: frames (named, coloured
// boxes around steps, kept in the rule as `frames`), the passes of a repeat in
// a run ("pass 2 of 5"), a step's pretended outcome for the next try, the
// palette's "In this rule" (the devices the rule already uses) and its
// ready-made pieces (a few steps that often go together).
import { signal } from '@preact/signals';
import type { Trace } from '../api/types';
import { Icon } from '../kit/icons';
import { cx } from '../kit/kit';
import { t, type Key } from '../text/t';
import { EMPTY, fillIds, get, insertAt, type Node, type Path, type Target } from './doc';
import { targetName } from './home';
import { pick } from './pick';
import { doc, replace } from './state';
import { choicesOf, OutcomeMore, outcomeOf, type StepOutcome } from './try-with';

// ---- frames ----

export const FRAME_COLORS = ['grey', 'blue', 'green', 'yellow', 'orange', 'red', 'purple'] as const;
const HUE: Record<string, string> = { grey: '#6b7280', blue: '#1f5fbf', green: '#1f8a4c', yellow: '#b08900', orange: '#c2610c', red: '#c4321f', purple: '#7b3fbf' };
type Frame = { title: string; color: string; steps: string[] };
type Box = { x: number; y: number; w: number; h: number; step?: Node };

const framesOf = (d: Node) => ((d.frames as Frame[] | undefined) ?? []).filter((f) => f && Array.isArray(f.steps));

/** The frames behind the nodes: each around the nodes of its steps, with its title above. */
export function FrameBoxes({ d, nodes }: { d: Node; nodes: Box[] }) {
  return (
    <>
      {framesOf(d).map((f, i) => {
        const inside = nodes.filter((n) => typeof n.step?.id === 'string' && f.steps.includes(n.step.id as string));
        if (!inside.length) return null;
        const pad = 14;
        const x = Math.min(...inside.map((n) => n.x)) - pad;
        const y = Math.min(...inside.map((n) => n.y)) - pad - 18;
        const w = Math.max(...inside.map((n) => n.x + n.w)) - x + pad;
        const h = Math.max(...inside.map((n) => n.y + n.h)) - y + pad;
        const c = HUE[f.color] ?? HUE.grey;
        return (
          <g key={`frame-${i}`} class="fl-frame">
            <rect x={x} y={y} width={w} height={h} rx={16} style={{ fill: `color-mix(in srgb, ${c} 9%, transparent)`, stroke: `color-mix(in srgb, ${c} 55%, transparent)` }} />
            <text x={x + 12} y={y + 15} class="fl-frame-title" style={{ fill: c }}>
              {f.title}
            </text>
          </g>
        );
      })}
    </>
  );
}

/** A step's frame in the inspector: which one it is in, a new one, out of it; the frame's name and colour. */
export function FrameControls({ step }: { step: Node }) {
  const d = doc.value;
  const id = step.id as string | undefined;
  if (!id) return null;
  const frames = framesOf(d);
  const at = frames.findIndex((f) => f.steps.includes(id));
  const put = (next: Frame[]) => replace({ ...doc.peek(), frames: next.filter((f) => f.steps.length).length ? next.filter((f) => f.steps.length) : undefined } as typeof d);
  const without = () => frames.map((f) => ({ ...f, steps: f.steps.filter((s) => s !== id) }));
  const choose = async () => {
    const items = [
      ...frames.map((f, i) => ({ label: f.title, data: String(i) })),
      { label: t('flow.frame_new'), data: 'new' },
      ...(at >= 0 ? [{ label: t('flow.frame_out'), data: 'out' }] : []),
    ];
    const v = await pick<string>({ kind: 'list', title: t('flow.frame'), items, current: at >= 0 ? String(at) : undefined });
    if (v === undefined) return;
    const rest = without();
    if (v === 'out') return put(rest);
    if (v === 'new') {
      const title = await pick<string>({ kind: 'text', title: t('flow.frame_name'), value: '' });
      if (!title?.trim()) return;
      return put([...rest, { title: title.trim().slice(0, 40), color: FRAME_COLORS[(frames.length + 1) % FRAME_COLORS.length]!, steps: [id] }]);
    }
    const k = Number(v);
    put(rest.map((f, i) => (i === k ? { ...f, steps: [...f.steps, id] } : f)));
  };
  const f = at >= 0 ? frames[at] : undefined;
  return (
    <div class="fl-frame-row">
      <button type="button" class="chip" onClick={() => void choose()} title={t('flow.frame_hint')}>
        <Icon name="layers" size={14} /> {f ? f.title : t('flow.frame_none')}
      </button>
      {f && (
        <>
          <span class="fl-frame-colors" role="group" aria-label={t('flow.frame_color')}>
            {FRAME_COLORS.map((c) => (
              <button
                type="button"
                key={c}
                class={cx('fl-swatch', f.color === c && 'is-on')}
                style={{ background: HUE[c] }}
                aria-label={t(`flow.color_${c}` as Key)}
                aria-pressed={f.color === c}
                onClick={() => put(frames.map((x, i) => (i === at ? { ...x, color: c } : x)))}
              />
            ))}
          </span>
          <button
            type="button"
            class="chip"
            onClick={async () => {
              const title = await pick<string>({ kind: 'text', title: t('flow.frame_name'), value: f.title });
              if (title?.trim()) put(frames.map((x, i) => (i === at ? { ...x, title: title.trim().slice(0, 40) } : x)));
            }}
          >
            {t('flow.frame_rename')}
          </button>
        </>
      )}
    </div>
  );
}

// ---- the passes of a repeat ----

/** The ids of every step inside a step, at any depth. */
function idsInside(s: Node): Set<string> {
  const out = new Set<string>();
  const walk = (list: unknown) => {
    if (!Array.isArray(list)) return;
    for (const x of list as Node[]) {
      if (!x || typeof x !== 'object') continue;
      if (typeof x.id === 'string') out.add(x.id);
      for (const k of ['steps', 'then', 'else', 'timed_out', 'failed']) walk(x[k]);
      walk((x.reminder as Node | undefined)?.steps);
      for (const b of (x.branches as unknown[] | undefined) ?? []) walk(Array.isArray(b) ? b : (b as Node).then);
    }
  };
  walk(s.steps);
  return out;
}

/** A repeat's passes in a run: each pass's trace entries of the steps inside it, in order. */
export function passesOf(trace: Trace | null, repeat: Node | undefined): Trace['steps'][] {
  const first = (repeat?.steps as Node[] | undefined)?.[0]?.id as string | undefined;
  if (!trace || !repeat || !first) return [];
  const inside = idsInside(repeat);
  const out: Trace['steps'][] = [];
  for (const s of trace.steps) {
    if (!inside.has(s.id)) continue;
    if (s.id === first || !out.length) out.push([]);
    out[out.length - 1]!.push(s);
  }
  return out;
}

/** The pass a person looks at: the repeat's id and the pass, from 0. */
export const passPick = signal<{ repeat: string; k: number } | null>(null);

/** Which pass of a repeat a run shows: "pass 2 of 5", earlier and later. */
export function PassPicker({ repeat, passes }: { repeat: Node; passes: number }) {
  if (passes < 2 || typeof repeat.id !== 'string') return null;
  const cur = passPick.value?.repeat === repeat.id ? passPick.value.k : passes - 1;
  const go = (k: number) => (passPick.value = { repeat: repeat.id as string, k });
  return (
    <div class="fl-passes" role="group" aria-label={t('flow.passes')}>
      <button type="button" class="icon-btn" disabled={cur <= 0} aria-label={t('flow.pass_before')} onClick={() => go(cur - 1)}>
        <Icon name="left" size={16} />
      </button>
      <span class="small">{t('flow.pass_of', { n: cur + 1, count: passes })}</span>
      <button type="button" class="icon-btn" disabled={cur >= passes - 1} aria-label={t('flow.pass_after')} onClick={() => go(cur + 1)}>
        <Icon name="right" size={16} />
      </button>
    </div>
  );
}

/** A step's result in the pass looked at, when it is inside the repeat whose pass was chosen. */
export function passResult(trace: Trace | null, d: Node, step: Node | undefined): { inPass: boolean; result?: Trace['steps'][number] & { count?: number } } {
  const pp = passPick.value;
  if (!pp || !trace || typeof step?.id !== 'string') return { inPass: false };
  const repeat = findStep(d, pp.repeat);
  if (!repeat || !idsInside(repeat).has(step.id)) return { inPass: false };
  const pass = passesOf(trace, repeat)[pp.k] ?? [];
  const all = pass.filter((x) => x.id === step.id);
  const last = all[all.length - 1];
  return { inPass: true, result: last && { ...last, count: all.length } };
}

function findStep(d: Node, id: string): Node | undefined {
  let found: Node | undefined;
  const walk = (list: unknown) => {
    if (found || !Array.isArray(list)) return;
    for (const x of list as Node[]) {
      if (!x || typeof x !== 'object') continue;
      if (x.id === id) return void (found = x);
      for (const k of ['steps', 'then', 'else', 'timed_out', 'failed']) walk(x[k]);
      walk((x.reminder as Node | undefined)?.steps);
      for (const b of (x.branches as unknown[] | undefined) ?? []) walk(Array.isArray(b) ? b : (b as Node).then);
    }
  };
  walk(d.then);
  walk(d.steps);
  return found;
}

// ---- a step's outcome, pretended for the next try ----

/** How steps end in the next try, by step id: the key of one of `choicesOf`'s outcomes. */
export const pretendSteps = signal<Record<string, string>>({});
/** For a message's answer, who gave it; for its reply, the words: by step id. */
export const pretendBy = signal<Record<string, string>>({});
export const pretendReply = signal<Record<string, string>>({});

/** The pretended outcomes for the run request. */
export function pretendedSteps(d: Node): StepOutcome[] {
  const picked = pretendSteps.value;
  return choicesOf(d).flatMap((c) => outcomeOf(c, picked[c.id], pretendBy.value[c.id], pretendReply.value[c.id]) ?? []);
}

/** "For the next try": as it would go, or how this step ends instead. */
export function OutcomePick({ step }: { step: Node }) {
  const id = step.id as string | undefined;
  const c = id ? choicesOf({ then: [step] } as Node).find((x) => x.id === id) : undefined;
  if (!c || !id) return null;
  const v = pretendSteps.value[id] ?? '';
  return (
    <>
      <label class="fl-outcome">
        <span class="small muted">{t('flow.outcome_for_try')}</span>
        <select class="input select" value={v} onChange={(e) => (pretendSteps.value = { ...pretendSteps.value, [id]: (e.target as HTMLSelectElement).value })}>
          <option value="">{t('ed.try_as_it_goes')}</option>
          {c.outcomes.map((o) => (
            <option value={o.key} key={o.key}>
              {o.label}
            </option>
          ))}
        </select>
      </label>
      <OutcomeMore
        c={c}
        picked={v}
        by={pretendBy.value[id] ?? ''}
        reply={pretendReply.value[id] ?? ''}
        onBy={(x) => (pretendBy.value = { ...pretendBy.value, [id]: x })}
        onReply={(x) => (pretendReply.value = { ...pretendReply.value, [id]: x })}
      />
    </>
  );
}

// ---- the palette: in this rule, ready-made pieces ----

/** The devices the rule already commands or listens to, once each. */
export function usedTargets(d: Node): { target: Target; label: string }[] {
  const out = new Map<string, { target: Target; label: string }>();
  const walk = (v: unknown) => {
    if (Array.isArray(v)) return v.forEach(walk);
    if (!v || typeof v !== 'object') return;
    const o = v as Node;
    const tg = o.target as Node | undefined;
    if (tg && typeof tg === 'object' && (typeof tg.device === 'string' || typeof tg.place === 'string')) {
      const key = JSON.stringify(tg);
      if (!out.has(key)) out.set(key, { target: tg as Target, label: targetName(tg as Target) });
    }
    Object.values(o).forEach(walk);
  };
  walk([d.when, d.then, d.steps]);
  return [...out.values()].slice(0, 12);
}

/** A command step to a device the rule uses: the device chosen, the command asked. */
export async function addForTarget(list: Path, at: number, target: Target) {
  const { askCommand } = await import('./say');
  replace(fillIds(insertAt(doc.peek(), list, at, { do: 'command', target, capability: '', command: '' })));
  await askCommand([...list, at]);
}

export const PIECES: { id: string; label: Key; help: Key; steps: () => Node[] }[] = [
  {
    id: 'on_then_off',
    label: 'flow.piece_on_then_off',
    help: 'flow.piece_on_then_off_help',
    steps: () => [
      { do: 'command', target: EMPTY, capability: 'onoff', command: 'turn_on' },
      { do: 'delay', for: { duration: 'PT5M' } },
      { do: 'command', target: EMPTY, capability: 'onoff', command: 'turn_off' },
    ],
  },
  {
    id: 'wait_or_tell',
    label: 'flow.piece_wait_or_tell',
    help: 'flow.piece_wait_or_tell_help',
    steps: () => [{ do: 'wait_until', expr: { op: 'eq', args: [{ value: EMPTY }, EMPTY] }, timeout: 'PT5M', timed_out: [{ do: 'notify', to: 'everyone', message: [{ text: '' }] }] }],
  },
  {
    id: 'ask_then_act',
    label: 'flow.piece_ask_then_act',
    help: 'flow.piece_ask_then_act_help',
    steps: () => [
      { do: 'notify', to: 'everyone', message: [{ text: '' }], actions: [{ label: t('common.yes'), answer: 'yes' }, { label: t('common.no'), answer: 'no' }], wait: 'PT10M', answer_into: 'answer' },
      { do: 'if', branches: [{ when: { op: 'eq', args: [{ var: 'answer' }, { option: 'yes' }] }, then: [] }] },
    ],
  },
  {
    id: 'retry_then_tell',
    label: 'flow.piece_retry_then_tell',
    help: 'flow.piece_retry_then_tell_help',
    steps: () => [{ do: 'command', target: EMPTY, capability: '', command: '', retry: { times: 2, gap: 'PT30S' }, failed: [{ do: 'notify', to: 'everyone', message: [{ text: '' }] }] }],
  },
  {
    id: 'remind_until',
    label: 'flow.piece_remind_until',
    help: 'flow.piece_remind_until_help',
    steps: () => [{ do: 'wait_until', expr: { op: 'eq', args: [{ value: EMPTY }, EMPTY] }, timeout: 'PT1H', reminder: { after: 'PT10M', steps: [{ do: 'notify', to: 'everyone', message: [{ text: '' }] }] } }],
  },
];

/** A ready-made piece's steps, at a place in a list, as one change. */
export function addPiece(list: Path, at: number, id: string) {
  const piece = PIECES.find((x) => x.id === id);
  if (!piece) return;
  let d = doc.peek();
  piece.steps().forEach((s, k) => (d = insertAt(d, list, at + k, s)));
  replace(fillIds(d));
  return get(doc.peek(), [...list, at]) as Node | undefined;
}
