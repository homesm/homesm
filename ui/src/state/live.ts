// The live store. Pages name the topics they show (useTopic); the store
// subscribes once per topic over the one event connection, keeps the data in
// signals every widget shares, and unsubscribes a while after the last user
// leaves. Readings are one signal per value, so a change re-renders only the
// tiles that show it. If the event connection cannot be opened, the store
// reads devices, places, modules and values once over HTTP so the home still
// shows; changes then arrive when the connection is back. A page in panel
// mode opens the connection as the wall panel it is (`?panel=pn_…`, or
// `?panel=` where the hub does not know it as one), and anew when that mode
// changes: chat then sends it no alert, overview or count, and takes no mark.
import { batch, computed, effect, signal, type Signal } from '@preact/signals';
import { useEffect } from 'preact/hooks';
import { api } from '../api/client';
import { EventConnection, type ConnectionState, type ServerMessage } from '../api/events';
import type { Device, Module, Notification, Operation, Place, Reading, Update } from '../api/types';
import { panel } from './panel';
import { setSystem } from './system';

export const devices = signal<Device[] | undefined>(undefined);
export const places = signal<Place[] | undefined>(undefined);
export const placeById = computed(() => new Map((places.value ?? []).map((p) => [p.id, p])));
export const deviceById = computed(() => new Map((devices.value ?? []).map((d) => [d.id, d])));
export const modules = signal<Module[] | undefined>(undefined);
export const operations = signal<ReadonlyMap<string, Operation>>(new Map());
/** HomeSM's own update, for an administrator of the installation (the topic `update`). */
export const update = signal<Update | undefined>(undefined);
/** Connection state, for the "reconnecting" notice. */
export const connection = signal<ConnectionState>('idle');
/** Bumped whenever any reading arrives, for summaries over many values. */
export const valuesTick = signal(0);

const readings = new Map<string, Signal<Reading | undefined>>();

export const valueKey = (device: string, part: string, capability: string, value: string) => `${device}/${part}/${capability}/${value}`;

/** The signal of one value; undefined until a reading arrives. */
export function reading(device: string, part: string, capability: string, value: string): Signal<Reading | undefined> {
  const k = valueKey(device, part, capability, value);
  let s = readings.get(k);
  if (!s) {
    s = signal<Reading | undefined>(undefined);
    readings.set(k, s);
  }
  return s;
}

/** Every reading that has arrived (for summaries; read valuesTick to stay current). */
export function allReadings(): Reading[] {
  const out: Reading[] = [];
  for (const s of readings.values()) {
    const r = s.peek();
    if (r) out.push(r);
  }
  return out;
}

const readingListeners = new Set<(key: string, r: Reading) => void>();
/** Called for every reading that arrives (the command path ends optimistic values with it). */
export function onReading(f: (key: string, r: Reading) => void) {
  readingListeners.add(f);
}

function putReadings(list: unknown) {
  if (!Array.isArray(list)) return;
  batch(() => {
    for (const r of list as Reading[]) {
      if (!r || typeof r.device !== 'string') continue;
      const s = reading(r.device, r.part, r.capability, r.value);
      const old = s.peek();
      if (old && old.at > r.at && old.quality === r.quality) continue; // an older reading arriving late
      s.value = r;
      for (const l of readingListeners) l(valueKey(r.device, r.part, r.capability, r.value), r);
    }
    valuesTick.value++;
  });
}

type WithId = { id: string; removed?: boolean };

/** Applies a `changed` message to a list: changed items replace theirs, new ones are added, removed ones go. */
function merge<T extends WithId>(target: Signal<T[] | undefined>, data: unknown) {
  const cur = target.peek() ?? [];
  let items: T[] = [];
  let removed: string[] = [];
  if (Array.isArray(data)) items = data as T[];
  else if (data && typeof data === 'object') {
    const d = data as { changed?: T[]; added?: T[]; updated?: T[]; removed?: (string | WithId)[] };
    items = [...(d.added ?? []), ...(d.updated ?? []), ...(d.changed ?? [])];
    removed = (d.removed ?? []).map((x) => (typeof x === 'string' ? x : x.id));
  }
  const map = new Map(cur.map((x) => [x.id, x]));
  for (const it of items) {
    if (!it || typeof it.id !== 'string') continue;
    if (it.removed) map.delete(it.id);
    else map.set(it.id, it);
  }
  for (const r of removed) map.delete(r);
  target.value = [...map.values()];
}

const goingOn = (op: Operation) => op.state === 'queued' || op.state === 'running';
/** What is known of an operation once `op` is heard: one that ended stays ended. The answer to the request that
 * began it may come after the event that ends it, and says how it was before. */
const newer = (known: Operation | undefined, op: Operation) => (known && !goingOn(known) && goingOn(op) ? known : op);

/** Those that ended are looked up by their id for a while (a page shows how its own went); no more of them than this. */
const ENDED_KEPT = 500;

/** Keeps operations as they are said now, all at once, and tells the listeners of each in its turn. `whole`: they are all there are. */
function putOperations(said: Operation[], whole = false): Operation[] {
  const known = operations.peek();
  const next = new Map(whole ? [] : known);
  const heard = said.map((o) => {
    const op = newer(next.get(o.id) ?? known.get(o.id), o);
    // Those that ended stand in the order they did.
    if (!goingOn(op)) next.delete(op.id);
    next.set(op.id, op);
    return op;
  });
  if (next.size > ENDED_KEPT) {
    let over = -ENDED_KEPT;
    for (const o of next.values()) if (!goingOn(o)) over++;
    for (const [k, o] of next) {
      if (over <= 0) break;
      if (!goingOn(o)) over -= Number(next.delete(k));
    }
  }
  operations.value = next;
  for (const op of heard) for (const l of opListeners) l(op);
  return heard;
}

/** Keeps an operation as it is said now, and answers what is known of it then. */
export const upsertOperation = (said: Operation): Operation => putOperations([said])[0] ?? said;
const opListeners = new Set<(op: Operation) => void>();
export function onOperation(f: (op: Operation) => void) {
  opListeners.add(f);
  return () => opListeners.delete(f);
}

// Listeners for topics whose messages are events rather than a resource.
const topicListeners = new Map<string, Set<(m: ServerMessage) => void>>();
export function onTopic(topic: string, f: (m: ServerMessage) => void) {
  let set = topicListeners.get(topic);
  if (!set) topicListeners.set(topic, (set = new Set()));
  set.add(f);
  return () => set.delete(f);
}

const setupListeners = new Set<(step: unknown) => void>();
/** A set-up conversation that moved on by itself (after a progress step). */
export function onSetupStep(f: (step: unknown) => void) {
  setupListeners.add(f);
  return () => setupListeners.delete(f);
}

let notificationHandler: ((n: Notification) => void) | undefined;
export function onNotification(f: (n: Notification) => void) {
  notificationHandler = f;
}

/** Topics the core refused; a page may choose another. */
export const refused = signal<ReadonlySet<string>>(new Set());

let endedHandler: ((error: ServerMessage['error']) => void) | undefined;
/** The core ended the connection: the person may not use the home now, or their session ended. */
export function onEnded(f: (error: ServerMessage['error']) => void) {
  endedHandler = f;
}

/**
 * Calls `f` with every message of the kind `type` (`chat_alert`, `chat_clear`,
 * `typing`, `read`, and `error` to learn that a topic was refused), before the
 * store's own handling, which it does not change; answers the function that
 * stops. Kept among the topics' listeners under `#<type>`, a name no topic has.
 */
export const onKind = (type: string, f: (m: ServerMessage) => void) => onTopic(`#${type}`, f);

function onMessage(m: ServerMessage) {
  for (const l of topicListeners.get(`#${m.type}`) ?? []) l(m);
  if (m.type === 'refused') return endedHandler?.(m.error);
  if (m.type === 'operation' && m.data) return void upsertOperation(m.data as Operation);
  if (m.type === 'notification' && m.data) return notificationHandler?.(m.data as Notification);
  if (m.type === 'setup' && m.data) {
    for (const l of setupListeners) l(m.data);
    return;
  }
  // A `reload` that names a topic is for that topic alone (chat's, after a read from the disk fell behind,
  // a queue that overflowed, or a chat file made anew): the core holds it no more.
  if (m.type === 'reload') return m.topic ? reloadTopic(m.topic, false) : resubscribeAll();
  if (m.type === 'error' || (!m.type && m.error)) {
    if (m.topic) {
      const next = new Set(refused.peek());
      next.add(m.topic);
      refused.value = next;
      const e = entries.get(m.topic);
      if (e) e.subscribed = false;
    }
    return;
  }
  const topic = m.topic;
  if (!topic || (m.type !== 'state' && m.type !== 'changed')) return;
  const full = m.type === 'state';
  if (full) fed = true;
  if (topic === 'system') {
    // The whole System of this page's home: what it leaves out is gone (a home's own time zone, its sun).
    if (m.data && typeof m.data === 'object') setSystem(m.data as never);
  } else if (topic === 'devices') {
    if (full) devices.value = m.data as Device[];
    else merge(devices, m.data);
  } else if (topic === 'places') {
    if (full) places.value = m.data as Place[];
    else merge(places, m.data);
  } else if (topic === 'modules') {
    if (full) modules.value = m.data as Module[];
    else merge(modules, m.data);
  } else if (topic === 'operations') {
    const list = Array.isArray(m.data) ? (m.data as Operation[]) : m.data ? [m.data as Operation] : [];
    // The whole state comes in no order (its times, all written alike, sort as text). What ended while the
    // connection was away is said only there: whoever waits for it is told as of any other.
    if (full) list.sort((a, b) => ((a.ended ?? a.started) < (b.ended ?? b.started) ? -1 : 1));
    if (full || list.length) putOperations(list, full);
  } else if (topic === 'update') {
    // Always the whole object.
    if (m.data && typeof m.data === 'object') update.value = m.data as Update;
  } else if (topic.startsWith('values:')) {
    putReadings(m.data);
  }
  for (const l of topicListeners.get(topic) ?? []) l(m);
}

// ---- subscriptions ----

/**
 * For a topic that catches up (chat's `chat:<cv>`): the last number the page
 * applied, sent as `since` each time the topic is subscribed, again too; or
 * undefined, for its full state. Asked at the moment the `sub` is sent.
 */
export type Since = () => number | undefined;

interface Entry {
  users: number;
  subscribed: boolean;
  releaseTimer?: ReturnType<typeof setTimeout>;
  since?: Since;
}
const entries = new Map<string, Entry>();
const UNSUB_AFTER = 10_000;
const PAUSE_HIDDEN_AFTER = 60_000;
/** Kept while the tab is hidden: small, and needed for notices; chat's overview and count keep its badge right. */
const KEEP_WHEN_HIDDEN = new Set(['system', 'operations', 'modules', 'update', 'chats', 'chat_count']);

/** The `sub` for these topics, with `since` for those that catch up; without one, as it always was (JSON leaves an undefined `since` out). */
function subOf(names: string[]): object {
  let since: Record<string, number> | undefined;
  for (const n of names) {
    const s = entries.get(n)?.since?.();
    if (s !== undefined) (since ??= {})[n] = s;
  }
  return { op: 'sub', topics: names, since };
}

/** Sends a client op of its own (`resync`, `typing`) on the one connection; false while it is not open. */
export const sendOp = (msg: { op: string } & Record<string, unknown>): boolean => conn.send(msg);

/**
 * Subscribes to one topic again, with its `since`: the core told it alone to
 * load again (`held` false: it holds it no more), or the page loads it anew
 * (its copy was dropped for another epoch, or it comes back after being
 * out), when it is left first: the core passes over a subscription to a
 * topic it holds. A topic nobody holds (let go less than 10 s before) is only
 * marked as not held, so taking it again subscribes it; nothing happens while
 * the tab is paused (it is subscribed when shown).
 */
export function reloadTopic(name: string, held = true) {
  const e = entries.get(name);
  if (e && !e.users && !held) e.subscribed = false;
  if (!e?.users || (paused && !KEEP_WHEN_HIDDEN.has(name)) || !conn.isOpen) return;
  e.subscribed = true;
  if (held) conn.send({ op: 'unsub', topics: [name] });
  conn.send(subOf([name]));
}
let paused = false;
const pending = new Set<string>();
let flushQueued = false;
let restLoaded = false;
/** The connection that is open has brought a topic's state: it fills the page now, the others follow. */
let fed = false;
/** How long a home that is shown already waits for the connection to come back before it is read over HTTP. */
const REST_AFTER = 4_000;
let restTimer: ReturnType<typeof setTimeout> | undefined;
let failedHandler: (() => void) | undefined;

/** What the connection's address names: a page in panel mode, the wall panel it is (none where the hub does not know it as one; an id is only small letters, digits and `_`). */
const panelQuery = (p = panel.peek()) => (p ? `?panel=${p.id ?? ''}` : '');

const conn = new EventConnection(
  {
    open() {
      restLoaded = false;
      refused.value = new Set();
      resubscribeAll();
    },
    message: onMessage,
    state(s) {
      connection.value = s;
      if (s === 'open' || s === 'idle') {
        clearTimeout(restTimer);
        restTimer = undefined;
      }
      if (s === 'open') return;
      fed = false;
      for (const e of entries.values()) e.subscribed = false;
      if (s === 'closed')
        restTimer ??= setTimeout(
          () => {
            restTimer = undefined;
            void loadByRest();
          },
          devices.peek() ? REST_AFTER : 0,
        );
    },
    failed() {
      failedHandler?.();
    },
  },
  panelQuery,
);

// Panel mode turned on or off, or the panel named anew: a connection that runs is opened again as it is now.
let opened = panelQuery();
effect(() => {
  const q = panelQuery(panel.value);
  if (q === opened) return;
  opened = q;
  if (connection.peek() !== 'idle') {
    conn.stop();
    conn.start();
  }
});

export function onConnectFailed(f: () => void) {
  failedHandler = f;
}

export function startEvents() {
  conn.start();
  // A core whose event connection does not answer still shows the home.
  setTimeout(() => {
    if (connection.peek() !== 'open') void loadByRest();
  }, REST_AFTER);
}

export function stopEvents() {
  conn.stop();
}

function resubscribeAll() {
  const names = [...entries].filter(([n, e]) => e.users > 0 && (!paused || KEEP_WHEN_HIDDEN.has(n))).map(([n]) => n);
  for (const n of names) entries.get(n)!.subscribed = true;
  if (names.length) conn.send(subOf(names));
}

function queueSub(name: string) {
  pending.add(name);
  if (flushQueued) return;
  flushQueued = true;
  queueMicrotask(() => {
    flushQueued = false;
    if (paused || !conn.isOpen) return pending.clear();
    const names = [...pending].filter((n) => {
      const e = entries.get(n);
      return e && e.users > 0 && !e.subscribed;
    });
    pending.clear();
    if (!names.length) return;
    for (const n of names) entries.get(n)!.subscribed = true;
    conn.send(subOf(names));
  });
}

/** Starts receiving a topic; answers the function that stops. A topic that catches up names its `since`. */
export function acquire(name: string, since?: Since): () => void {
  let e = entries.get(name);
  if (!e) entries.set(name, (e = { users: 0, subscribed: false }));
  const entry = e;
  if (since) entry.since = since;
  entry.users++;
  clearTimeout(entry.releaseTimer);
  if (!entry.subscribed) queueSub(name);
  let released = false;
  return () => {
    if (released) return;
    released = true;
    entry.users = Math.max(0, entry.users - 1);
    if (entry.users > 0) return;
    entry.releaseTimer = setTimeout(() => {
      if (entry.users > 0 || !entry.subscribed) return;
      entry.subscribed = false;
      conn.send({ op: 'unsub', topics: [name] });
    }, UNSUB_AFTER);
  };
}

/** Receives the given topics while the component is shown. */
export function useTopics(...names: (string | false | undefined | null)[]) {
  const list = names.filter((n): n is string => !!n);
  const key = list.join(' ');
  useEffect(() => {
    const releases = list.map((n) => acquire(n));
    return () => releases.forEach((r) => r());
  }, [key]);
}

/** Reads what the event connection would have sent, once, over HTTP: the devices shown now first. What the connection
 * brings meanwhile is newer, so the rest is left out then. */
async function loadByRest() {
  if (restLoaded) return;
  restLoaded = true;
  try {
    const [d, p, m] = await Promise.all([api.devices(), api.places(), api.modules().catch(() => undefined)]);
    if (connection.peek() === 'open' && devices.peek()) return;
    batch(() => {
      devices.value = d;
      places.value = p;
      if (m) modules.value = m;
    });
    const users = (of?: string | null) => (of ? (entries.get(`values:${of}`)?.users ?? 0) : 0);
    const isShown = (x: Device) => users(x.id) + users(x.place) > 0;
    const queue = [...d.filter(isShown), ...d.filter((x) => !isShown(x))].map((x) => x.id);
    const worker = async () => {
      for (let did = queue.shift(); did && !fed; did = queue.shift()) {
        try {
          const read = await api.values(did);
          if (!fed) putReadings(read);
        } catch {
          /* a device whose values cannot be read shows as unknown */
        }
      }
    };
    await Promise.all([worker(), worker(), worker(), worker()]);
  } catch {
    restLoaded = false;
  }
}

// A hidden tab stops live values after a while, to spare the core, and gets
// the current state again when it is shown.
if (typeof document !== 'undefined') {
  let hideTimer: ReturnType<typeof setTimeout> | undefined;
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      hideTimer = setTimeout(() => {
        paused = true;
        const names = [...entries].filter(([n, e]) => e.subscribed && !KEEP_WHEN_HIDDEN.has(n)).map(([n]) => n);
        for (const n of names) entries.get(n)!.subscribed = false;
        if (names.length) conn.send({ op: 'unsub', topics: names });
      }, PAUSE_HIDDEN_AFTER);
    } else {
      clearTimeout(hideTimer);
      if (paused) {
        paused = false;
        resubscribeAll();
      }
      conn.kick();
    }
  });
  window.addEventListener('online', () => conn.kick());
}
