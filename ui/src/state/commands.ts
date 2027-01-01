// The one command path of the UI. A command shows its effect at once
// (optimistic), is sent, and is then corrected by what the device reports:
// the operation ends confirmed, sent (no confirmation), failed or unknown.
// Failures are said once, calmly, with the device's name; a part keeps a
// small mark of its last outcome for a few seconds.
import { batch, signal, type Signal } from '@preact/signals';
import { api, ApiError } from '../api/client';
import type { Operation, Saying } from '../api/types';
import { t } from '../text/t';
import { onOperation, onReading, reading, upsertOperation, valueKey } from './live';
import { toast } from './toasts';
import { errorText } from './errors';

export interface Optimistic {
  part: string;
  capability: string;
  value: string;
  data: unknown;
}

interface Pending {
  data: unknown;
  since: number;
  by: number;
}

interface Outcome {
  state: string;
  at: number;
  by: number;
  evidence?: string;
}

/** Commands are numbered as they are given: what an earlier one shows, clears or ends never touches what a later
 * one to the same part shows. */
let given = 0;

// A signal for each, as with the readings (live.ts), so that a command redraws only what shows what it
// acts on; no more of them than values and parts that were shown or commanded.
/** Values shown before the device has answered, by `valueKey`. */
const pendingValues = new Map<string, Signal<Pending | undefined>>();
/** The last outcome of each device part ("d_x/main"), kept for a few seconds. */
const partOutcomes = new Map<string, Signal<Outcome | undefined>>();

function of<T>(all: Map<string, Signal<T | undefined>>, key: string): Signal<T | undefined> {
  let s = all.get(key);
  if (!s) all.set(key, (s = signal<T | undefined>(undefined)));
  return s;
}

/** What a command's end that is neither confirmed nor sent is called, in a few words. */
export const outcomeText = (state: string) => t(state === 'demo' ? 'outcome.demo' : state === 'failed' ? 'outcome.failed' : 'outcome.unknown');

/** The last outcome of a device part, for a few seconds after its command. */
export const partOutcome = (device: string, part: string) => of(partOutcomes, `${device}/${part}`).value;

const FINAL = new Set(['confirmed', 'sent', 'failed', 'unknown', 'cancelled', 'done']);
const tracked = new Map<string, { by: number; keys: string[]; parts: string[]; name: string; timer?: ReturnType<typeof setTimeout> }>();

function setPending(keys: [string, unknown][], by: number) {
  const since = Date.now();
  batch(() => {
    for (const [k, d] of keys) of(pendingValues, k).value = { data: d, since, by };
  });
}

function clearPending(keys: string[], by: number) {
  batch(() => {
    for (const k of keys) if (of(pendingValues, k).peek()?.by === by) of(pendingValues, k).value = undefined;
  });
}

function markParts(parts: string[], state: string, by: number, evidence?: string) {
  const mark = { state, at: Date.now(), by, evidence };
  batch(() => {
    for (const p of parts) if ((of(partOutcomes, p).peek()?.by ?? 0) <= by) of(partOutcomes, p).value = mark;
  });
  setTimeout(
    () =>
      batch(() => {
        for (const p of parts) if (of(partOutcomes, p).peek() === mark) of(partOutcomes, p).value = undefined;
      }),
    state === 'confirmed' ? 1500 : 8000,
  );
}

function finish(op: Operation) {
  const tr = tracked.get(op.id);
  if (!tr || !FINAL.has(op.state)) return;
  tracked.delete(op.id);
  clearTimeout(tr.timer);
  const state = op.state === 'done' ? 'confirmed' : op.state;
  markParts(tr.parts, state, tr.by, op.evidence);
  if (state === 'failed' || state === 'unknown' || state === 'cancelled') {
    clearPending(tr.keys, tr.by);
    const groupFailed = op.parts?.filter((p) => p.state === 'failed' || p.state === 'unknown').length ?? 0;
    toast({
      tone: 'warn',
      text: state === 'failed' ? t('outcome.failed_named', { name: tr.name }) : t('outcome.unknown_named', { name: tr.name }),
      detail: groupFailed ? t('outcome.group_parts', { count: groupFailed }) : op.error || op.evidence,
    });
    return;
  }
  // Confirmed: the reading follows (or has arrived). Sent: there is no reading to wait for.
  setTimeout(() => clearPending(tr.keys, tr.by), state === 'confirmed' ? 1200 : 3000);
}

onOperation(finish);

// A reading newer than the command ends the optimistic value early.
// A reading that differs is an old report while the command is on its way;
// the operation's end clears it.
onReading((key, r) => {
  const p = pendingValues.get(key)?.peek();
  if (p && Date.parse(r.at) >= p.since - 500 && same(p.data, r.data)) clearPending([key], p.by);
});

function same(a: unknown, b: unknown): boolean {
  if (typeof a === 'number' && typeof b === 'number') return Math.abs(a - b) < 1;
  return JSON.stringify(a) === JSON.stringify(b);
}

/** The core did not take the command given as the `by`-th: the parts show the last reading again and say so; a demo says it is turned off there. */
function notTaken(e: unknown, keys: string[], parts: string[], name: string, by: number) {
  clearPending(keys, by);
  if (e instanceof ApiError && e.code === 'not_in_demo') return markParts(parts, 'demo', by);
  markParts(parts, 'failed', by);
  toast({ tone: 'warn', text: t('outcome.failed_named', { name }), detail: errorText(e) });
}

async function track(said: Operation, keys: string[], parts: string[], name: string, by: number, waitMs = 12_000) {
  tracked.set(said.id, { by, keys, parts, name });
  // Its end may have come already, before the answer that names it.
  const op = upsertOperation(said);
  if (FINAL.has(op.state)) return finish(op);
  // If the event connection does not bring the outcome, ask once after the deadline.
  const tr = tracked.get(op.id);
  if (tr)
    tr.timer = setTimeout(async () => {
      if (!tracked.has(op.id)) return;
      try {
        const now = await api.operation(op.id);
        upsertOperation(now);
        if (!FINAL.has(now.state)) finish({ ...now, state: 'unknown' });
      } catch {
        finish({ ...op, state: 'unknown' });
      }
    }, waitMs);
}

/** Sends a command to one part of a device. */
export async function command(
  device: { id: string; name: string },
  part: string,
  capability: string,
  cmd: string,
  args?: Record<string, unknown>,
  optimistic: Optimistic[] = [],
) {
  const by = ++given;
  const keys = optimistic.map((o) => [valueKey(device.id, o.part, o.capability, o.value), o.data] as [string, unknown]);
  setPending(keys, by);
  const partKey = `${device.id}/${part}`;
  markParts([partKey], 'sending', by);
  try {
    const op = await api.command(device.id, { part, capability, command: cmd, ...(args ? { args } : {}) });
    await track(op, keys.map((k) => k[0]), [partKey], device.name, by);
  } catch (e) {
    notTaken(e, keys.map((k) => k[0]), [partKey], device.name, by);
  }
}

/** Sends a command to every part of a kind in a place, and with `inner` in the places inside it. */
export async function groupCommand(
  place: { id: string; name: string },
  kind: string,
  capability: string,
  cmd: string,
  targets: { device: string; part: string }[],
  optimistic?: { value: string; data: unknown },
  args?: Record<string, unknown>,
  inner = false,
) {
  const by = ++given;
  const keys: [string, unknown][] = optimistic ? targets.map((x) => [valueKey(x.device, x.part, capability, optimistic.value), optimistic.data]) : [];
  setPending(keys, by);
  const parts = targets.map((x) => `${x.device}/${x.part}`);
  markParts(parts, 'sending', by);
  try {
    const op = await api.placeCommand(place.id, { kind, capability, command: cmd, ...(args ? { args } : {}), ...(inner ? { include_inner_places: true } : {}) });
    await track(op, keys.map((k) => k[0]), parts, place.name, by);
  } catch (e) {
    notTaken(e, keys.map((k) => k[0]), parts, place.name, by);
  }
}

/** A voice says a text on players; the players are marked until it has been said. */
export async function say(voice: { id: string; name: string }, s: Saying): Promise<Operation | undefined> {
  const by = ++given;
  const parts = s.on.map((x) => `${x.device}/${x.part}`);
  markParts([`${voice.id}/${s.part}`, ...parts], 'sending', by);
  try {
    const op = await api.say(voice.id, s);
    // A saying ends once every player has played the clip: at most six minutes.
    await track(op, [], [`${voice.id}/${s.part}`, ...parts], voice.name, by, 6 * 60_000);
    return op;
  } catch (e) {
    notTaken(e, [], [`${voice.id}/${s.part}`, ...parts], voice.name, by);
    return undefined;
  }
}

/** The value to show: the optimistic one while a command is on its way, else the last reading. */
export function shown(device: string, part: string, capability: string, value: string) {
  const r = reading(device, part, capability, value).value;
  const p = of(pendingValues, valueKey(device, part, capability, value)).value;
  return { reading: r, data: p ? p.data : (r?.data as unknown), pending: !!p };
}

export { ApiError };
