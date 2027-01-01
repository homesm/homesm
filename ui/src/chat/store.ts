// Chat on the one event connection (docs/development/ui.md, "Chat"):
// the overview from the topic `chats`, the copies of the
// conversations, the topic `chat:<cv>` held only while one is open, writing
// marks and read marks, and the queue of what the person writes. How a copy
// applies what arrives is sync.ts; how the queue sends is queue.ts.
//
// - A conversation's topic is held while it is open on the screen (or on a
//   Chat card), and subscribed with `since` set to the last number the copy
//   applied, after a `reload` and on a new connection too. In a hidden tab
//   the events client lets it go and it comes back with `since`.
// - A read mark goes with the epoch it was read in, at most once in 2 s; a
//   writing mark at most once in 3 s, and none in a conversation of more
//   than 20 people. A page in panel mode sends neither.
// - Being out deletes the copy, what waited to be sent there and its unsent
//   text, and tells the person.
// - What it holds in memory is the signed-in person's: when they sign out or
//   another person signs in, the copies, the overview, the count and the
//   queue's and drafts' views go. What the device keeps (the queue, the
//   drafts) is kept under each person's own key and never shown to another.
import { effect, signal, type Signal } from '@preact/signals';
import { ApiError, away, here } from '../api/client';
import { chatCount, chatKey } from '../state/chat';
import { acquire, connection, onKind, onTopic, reloadTopic, sendOp } from '../state/live';
import { panel } from '../state/panel';
import { demo, session, system } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import { bare, chat, type Change, type Conversation, type Message, type MessageAnswer, type Messages, type Part, type Read, type Summary, type Typing } from './api';
import { nameOf } from './names';
import { Drafts, localShelf, messageOf, Queue, type Via, type Waiting } from './queue';
import { Copy, Pace, present, Typists, TYPING_EVERY_MS, TYPING_MEMBERS_MAX, type Effect } from './sync';

/** Copies kept in memory: the conversations open now and the last ones open, to catch up with `since` when opened again. */
export const COPIES_MAX = 8;
/** A read mark is sent at most once in this long; the core writes it at its minute and takes the later. */
export const READ_EVERY_MS = 2000;
/** Conversations in the overview at most: a home has at most 200. */
export const OVERVIEW_MAX = 200;
/** The first try again after a fault of the hub; it doubles up to RETRY_MAX_MS. No answer waits for the connection instead. */
const RETRY_MIN_MS = 2000;
const RETRY_MAX_MS = 60_000;

export const topicOf = (cv: string) => `chat:${cv}`;
const me = () => session.peek()?.person?.id ?? '';
/** Calls `f` whenever the person signed in changes: they signed out, or another person signed in. */
export function onPerson(f: () => void) {
  let was = me();
  effect(() => {
    const p = session.value?.person?.id ?? '';
    if (p !== was) {
      was = p;
      f();
    }
  });
}
/** The home this page shows: a home of this installation, a linked one, or the one plain paths answer for. */
export const homeOfPage = () => (here ?? away)?.id ?? system.peek()?.home ?? '';
/** A conversation's name for the person, or "this conversation" when the page never read it. */
const called = (c: Parameters<typeof nameOf>[0]) => nameOf(c, me()) || t('chat.this_conversation');

// ---- the overview

/** The asker's conversations from the topic `chats`, by id; undefined until its state came. */
export const overview = signal<ReadonlyMap<string, Summary> | undefined>(undefined);

/** Follows the overview while the Chat page (or anything that shows it) is open; answers the function that stops. */
export const holdOverview = () => acquire('chats');

onTopic('chats', (m) => {
  const d = m.data as { conversations?: Summary[] } | (Summary & { removed?: boolean }) | undefined;
  if (!d || typeof d !== 'object') return;
  if (m.type === 'state' && 'conversations' in d && Array.isArray(d.conversations)) {
    const was = overview.peek();
    const now = (overview.value = new Map(d.conversations.slice(0, OVERVIEW_MAX).map((c) => [c.id, c])));
    for (const c of d.conversations) staleCopy(c);
    // One it leaves out (on a new connection, after a `reload`): the person is out of it.
    for (const [id, c] of was ?? []) if (!now.has(id)) noLongerIn(id, c);
    return;
  }
  if (m.type !== 'changed' || !('id' in d) || typeof d.id !== 'string') return;
  const next = new Map(overview.peek() ?? []);
  if ('removed' in d && d.removed) {
    const was = next.get(d.id);
    next.delete(d.id);
    overview.value = next;
    noLongerIn(d.id, was);
    return;
  }
  if (!next.has(d.id) && next.size >= OVERVIEW_MAX) return;
  next.set(d.id, d as Summary);
  overview.value = next;
  staleCopy(d as Summary);
});

/** The overview in the order the Chat page lists it: Family first, then by the last message, newest first. */
export function ordered(): Summary[] {
  const all = [...(overview.value?.values() ?? [])];
  return (demo.value ? all.map(demo.value.readHere) : all).sort((a, b) => Number(b.kind === 'home') - Number(a.kind === 'home') || (b.last?.at ?? '').localeCompare(a.last?.at ?? ''));
}

// ---- the copies

export interface Held {
  readonly cv: string;
  readonly copy: Copy;
  /** The copy's version, for whatever draws it. */
  readonly tick: Signal<number>;
  /** Who is writing now, other than the person. */
  readonly typing: Signal<string[]>;
  /** The topic was refused (`chat_off`, `forbidden`): its code. */
  readonly refused: Signal<string | undefined>;
  users: number;
  /** Of them, those that show it as open, for alerts: a Chat card moves no read mark, so it does not count. */
  readers: number;
  release?: () => void;
  readonly typists: Typists;
  typingTimer?: ReturnType<typeof setTimeout>;
  readonly typingPace: Pace;
  /** The epoch the read marks below count in: another epoch's numbers start again. */
  readEpoch?: string;
  readSent: number;
  readWant: number;
  readAt: number;
  readTimer?: ReturnType<typeof setTimeout>;
  readonly off: () => void;
}

const held = new Map<string, Held>();

/** The copy of a conversation, made when first asked for; the last used of those not open goes beyond COPIES_MAX. */
export function heldOf(cv: string): Held {
  let e = held.get(cv);
  if (e) {
    held.delete(cv);
    held.set(cv, e);
    return e;
  }
  const copy = new Copy(cv, me());
  const made: Held = {
    cv,
    copy,
    tick: signal(0),
    typing: signal([]),
    refused: signal(undefined),
    users: 0,
    readers: 0,
    typists: new Typists(),
    typingPace: new Pace(TYPING_EVERY_MS),
    readSent: -1,
    readWant: -1,
    readAt: -Infinity,
    off: onTopic(topicOf(cv), (m) => fromTopic(made, m)),
  };
  e = made;
  held.set(cv, e);
  // The one being made is never the one that goes: it is about to be used.
  for (const [k, x] of held) {
    if (held.size <= COPIES_MAX) break;
    if (x.users === 0 && k !== cv) forget(k);
  }
  return e;
}

function forget(cv: string) {
  const e = held.get(cv);
  if (!e) return;
  e.off();
  e.release?.();
  clearTimeout(e.typingTimer);
  clearTimeout(e.readTimer);
  held.delete(cv);
}

/**
 * Opens a conversation: holds its topic, with `since` from its copy, while
 * it is open. Answers it and the function that closes it. `reads`: it is
 * open for reading, as the conversation's page is (no alert comes for it); a
 * Chat card, which moves no read mark, opens it without.
 */
export function open(cv: string, reads = true): { held: Held; close: () => void } {
  const e = heldOf(cv);
  e.users++;
  if (reads) e.readers++;
  if (e.users === 1) {
    e.refused.value = undefined;
    const ended = e.copy.out;
    e.release = acquire(topicOf(cv), () => e.copy.subscribing());
    // Being out ended the topic at the core, which the events client may still count as held: subscribed afresh.
    if (ended) reloadTopic(topicOf(cv));
  }
  let closed = false;
  return {
    held: e,
    close: () => {
      if (closed) return;
      closed = true;
      e.users = Math.max(0, e.users - 1);
      if (reads) e.readers = Math.max(0, e.readers - 1);
      if (e.users > 0) return;
      e.release?.();
      e.release = undefined;
    },
  };
}

/** Whether a conversation of this page's home is open on the screen now for reading: a Chat card does not count. */
export const isOpen = (cv: string) => (held.get(cv)?.readers ?? 0) > 0 && !document.hidden;

function fromTopic(e: Held, m: { type?: string; data?: unknown }) {
  const before = e.copy.header;
  if (m.type === 'state' && m.data) run(e, e.copy.state(m.data as Messages), before);
  else if (m.type === 'changed' && m.data) {
    const c = m.data as Change;
    run(e, e.copy.change(c), before);
    const by = c.message?.author;
    if (by?.kind === 'person' && by.id && e.typists.clear(by.id)) typingChanged(e);
  }
  e.tick.value = e.copy.version;
}

/** Carries out what a copy asked for. */
function run(e: Held, effects: Effect[], before: Conversation | undefined) {
  for (const x of effects) {
    if (x.kind === 'resync') sendOp({ op: 'resync', topic: topicOf(e.cv), since: x.since });
    else if (x.kind === 'reload') reloadTopic(topicOf(e.cv));
    else if (x.kind === 'reset') {
      if (x.unsent.length)
        queue().keepUnsent(
          e.cv,
          x.unsent.map((m) => ({ key: m.client_id!, parts: bare(m.parts), written: Date.parse(m.written ?? m.at), ...(m.reply_to ? { reply_to: m.reply_to } : {}) })),
        );
      toast({ tone: 'info', key: `chat-reset-${e.cv}`, text: x.unsent.length ? t('chat.reset_unsent', { count: x.unsent.length }) : t('chat.reset') });
    } else if (x.kind === 'out') gone(e.cv, before ?? overview.peek()?.get(e.cv));
  }
}

/**
 * The person is out of a conversation: what waited and its unsent text go, and they are told; not when nothing here ever
 * was theirs of it (`was`: as they last had it), as for a Chat card of a conversation they are not in.
 */
function gone(cv: string, was: Conversation | Summary | undefined) {
  const dropped = queue().dropConversation(cv);
  const draft = drafts().delete(cv);
  const e = held.get(cv);
  if (e) {
    e.release?.();
    e.release = undefined;
    e.tick.value = e.copy.version;
  }
  if (!was && !dropped && !draft) return;
  const name = called(was);
  toast({ tone: 'info', key: `chat-out-${cv}`, text: dropped ? t('chat.out_waiting', { name, count: dropped }) : t('chat.out', { name }) });
}

/** The overview says the person is no longer in one: told when it was not open, or something of theirs waited there. */
function noLongerIn(cv: string, was: Summary | undefined) {
  const e = held.get(cv);
  if (e && e.users > 0) return; // its topic says so
  const name = called(e?.copy.header ?? was);
  const dropped = queue().dropConversation(cv);
  const draft = drafts().delete(cv);
  if (e) forget(cv);
  if (dropped || draft) toast({ tone: 'info', key: `chat-out-${cv}`, text: dropped ? t('chat.out_waiting', { name, count: dropped }) : t('chat.out', { name }) });
}

/** A copy of another epoch than the overview's, not open: it is read anew when opened. */
function staleCopy(s: Summary) {
  const e = held.get(s.id);
  if (e && e.users === 0 && e.copy.epoch !== undefined && e.copy.epoch !== s.epoch) forget(s.id);
}

// A topic refused: `not_member` is being out (one missed while away); the others are shown.
onKind('error', (m) => {
  if (!m.topic?.startsWith('chat:')) return;
  const e = held.get(m.topic.slice(5));
  if (!e) return;
  const code = m.error?.code ?? 'internal';
  if (code === 'not_member') {
    const before = e.copy.header;
    run(e, e.copy.leave(), before);
  } else e.refused.value = code;
  e.tick.value = e.copy.version;
});

onKind('read', (m) => {
  const r = m.data as Read | undefined;
  const e = r && held.get(r.conversation);
  if (!e) return;
  e.copy.readMark(r);
  e.tick.value = e.copy.version;
});

onKind('typing', (m) => {
  const d = m.data as Typing | undefined;
  const e = d && held.get(d.conversation);
  if (!e || d.by === me()) return;
  e.typists.add(d.by, d.ttl_ms, Date.now());
  typingChanged(e);
});

/** Who writes now, and an exact timer for when the next mark ends. */
function typingChanged(e: Held, now = Date.now()) {
  clearTimeout(e.typingTimer);
  e.typing.value = e.typists.who(now);
  const next = e.typists.next();
  if (next !== undefined) e.typingTimer = setTimeout(() => typingChanged(e), Math.max(0, next - now));
}

/** What a route answered with one message (an edit, a removal, a reaction, a button's answer): applied to the copy by its `rev`. */
export function applyAnswer(cv: string, a: MessageAnswer) {
  const e = held.get(cv);
  if (!e) return;
  run(e, e.copy.answer(a.epoch, a.message), e.copy.header);
  e.tick.value = e.copy.version;
}

/** Presses a button of a message of the home: one whose step no longer waits is answered `409` with the message as it is now (`error.current`), which takes its place, settled as no longer asked; another refusal is the caller's to say. */
export async function press(cv: string, m: Message, button: string) {
  try {
    applyAnswer(cv, await chat.answer(cv, m.id, button));
  } catch (e) {
    const epoch = held.get(cv)?.copy.epoch;
    if (!(e instanceof ApiError && e.current && epoch)) throw e;
    applyAnswer(cv, { epoch, message: e.current as Message });
  }
}

/** The person came back to the end after reading earlier pages: the newest come again, with `since` from the newest held. */
export function toNewest(cv: string) {
  const e = held.get(cv);
  if (!e) return;
  run(e, e.copy.back(), e.copy.header);
  e.tick.value = e.copy.version;
}

/** The message a conversation is opened at (a search's find), until the page showed it. */
export const target = signal<{ cv: string; id: string } | undefined>(undefined);

/** Shows a message the copy may not hold: the page around it is read and put in its place (`around`). */
export async function around(cv: string, id: string) {
  const e = held.get(cv);
  if (!e || !e.copy.epoch || e.copy.messages.has(id)) return;
  const page = await chat.messages(cv, { around: id });
  run(e, e.copy.around(page), e.copy.header);
  e.tick.value = e.copy.version;
}

/** A page older than the copy holds, as the person scrolls up. */
export async function older(cv: string) {
  const e = held.get(cv);
  const first = e?.copy.list()[0];
  if (!e || !e.copy.epoch || !e.copy.older) return;
  const page = await chat.messages(cv, first ? { before: first.place } : {});
  run(e, e.copy.page(page), e.copy.header);
  e.tick.value = e.copy.version;
}

/**
 * The person has seen the conversation up to `seq`: their read mark moves,
 * with the epoch it was read in, at most once in READ_EVERY_MS. Not from a
 * page in panel mode.
 */
export function seen(cv: string, seq: number, now = Date.now()) {
  const e = held.get(cv);
  const h = e?.copy.header;
  if (!e || !h || panel.peek()) return;
  // The chat file is another (restored, or made anew): its numbers are not the old one's.
  if (e.readEpoch !== e.copy.epoch) {
    clearTimeout(e.readTimer);
    e.readTimer = undefined;
    e.readSent = e.readWant = -1;
    e.readEpoch = e.copy.epoch;
  }
  const s = Math.min(seq, e.copy.last);
  if (s <= (h.my_read ?? -1) || s <= e.readSent || s <= e.readWant) return;
  e.readWant = s;
  if (e.readTimer) return;
  const wait = e.readAt + READ_EVERY_MS - now;
  if (wait <= 0) sendRead(e, now);
  else e.readTimer = setTimeout(() => sendRead(e, Date.now()), wait);
}

function sendRead(e: Held, now: number) {
  e.readTimer = undefined;
  const s = e.readWant;
  const epoch = e.copy.epoch;
  if (s <= e.readSent || !epoch || epoch !== e.readEpoch) return;
  e.readSent = s;
  e.readAt = now;
  e.copy.readHere(s);
  e.tick.value = e.copy.version;
  // A mark that was lost is made good by the next one, the same number again too.
  chat.read(e.cv, s, epoch).catch(() => {
    if (e.readEpoch !== epoch) return;
    e.readSent = Math.min(e.readSent, s - 1);
    if (e.readWant === s) e.readWant = s - 1;
  });
}

/** The person is writing in an open conversation: said at most once in 3 s, not in panel mode, not above 20 people. */
export function writing(cv: string, now = Date.now()) {
  const e = held.get(cv);
  const h = e?.copy.header;
  if (!e || !h || e.users === 0 || panel.peek() || demo.peek() || present(h).length > TYPING_MEMBERS_MAX) return;
  if (e.typingPace.may(now)) sendOp({ op: 'typing', conversation: cv });
}

// ---- what the person writes

let queueOf: { key: string; queue: Queue } | undefined;
let draftsOf: { key: string; drafts: Drafts } | undefined;
/** Counts every change of what waits, for whatever shows it. */
export const waitingTick = signal(0);

/** The queue of this home and person. */
export function queue(): Queue {
  const key = chatKey('waiting');
  if (queueOf?.key !== key)
    queueOf = {
      key,
      queue: new Queue(localShelf(key), {
        // A sending still under way when another person signed in sends nothing more with their sign-in: it waits;
        // and its answer, which is the one before's, never reaches the memory of the one now signed in.
        send: (w, waited) => (queueOf?.key === key ? chat.write(w.cv, messageOf(w, waited)) : Promise.reject(new ApiError(401, 'unauthorized'))),
        sent: (w, a) => queueOf?.key === key && applyAnswer(w.cv, a),
        refused(w) {
          if (queueOf?.key !== key || isOpen(w.cv)) return; // shown there as "not sent"
          toast({ tone: 'warn', key: `chat-refused-${w.cv}`, text: t('chat.not_sent', { name: called(held.get(w.cv)?.copy.header ?? overview.peek()?.get(w.cv)) }) });
        },
        // Answered `not_member`: out of it, as being out is, open or not.
        out(w) {
          if (queueOf?.key !== key) return;
          const e = held.get(w.cv);
          if (e?.users) run(e, e.copy.leave(), e.copy.header);
          else noLongerIn(w.cv, overview.peek()?.get(w.cv));
        },
        changed: () => waitingTick.value++,
      }),
    };
  return queueOf.queue;
}

/** The unsent text of each conversation, of this home and person. */
export function drafts(): Drafts {
  const key = chatKey('drafts');
  if (draftsOf?.key !== key) draftsOf = { key, drafts: new Drafts(localShelf(key)) };
  return draftsOf.drafts;
}

/** What waits in a conversation, or was not sent, in the order written. */
export function waiting(cv: string): Waiting[] {
  void waitingTick.value;
  return queue().list(cv);
}

/** Writes a message: it waits in the queue until the home has it. Answers it, or why it cannot wait. One written at a wall panel carries `via`; one written while the home cannot be reached waits on the device, and says so when it goes. */
export function write(cv: string, parts: Part[], reply?: { to?: string; key?: string; via?: Via }) {
  // What is written shows at the end: the person is taken back to the newest.
  if (held.get(cv)?.copy.newer) toNewest(cv);
  const w = queue().add(cv, parts, Date.now(), { ...reply, away: connection.peek() !== 'open' });
  if (typeof w === 'object') void flush();
  return w;
}

/** A message with a picture, which never waits, as the core stored it: shown at the end, the person taken back to the newest. */
export function wrote(cv: string, a: MessageAnswer) {
  if (held.get(cv)?.copy.newer) toNewest(cv);
  applyAnswer(cv, a);
}

/** Sends one that was not sent again. */
export function sendAgain(key: string) {
  queue().again(key, Date.now());
  void flush();
}

/** Discards one that was not sent: a reply held for it goes now, as a message of its own. */
export function discard(key: string) {
  queue().discard(key);
  void flush();
}

let retryTimer: ReturnType<typeof setTimeout> | undefined;
let backoff = RETRY_MIN_MS;

/** Sends what waits; tries again when the core said, after a fault of the hub, or when the connection opens again. */
export async function flush() {
  clearTimeout(retryTimer);
  retryTimer = undefined;
  const r = await queue().flush(() => Date.now());
  if (!r) {
    backoff = RETRY_MIN_MS;
    return;
  }
  // No answer: the connection opening again is the sign that the home answers. A sign-in that ended
  // or the person's hours: only the connection opening again, after they may use the home again.
  if (r.held || (r.after === null && connection.peek() !== 'open')) return;
  const after = r.after ?? backoff;
  backoff = Math.min(RETRY_MAX_MS, backoff * 2);
  retryTimer = setTimeout(() => void flush(), after);
}

// The home answers again: what waited goes.
effect(() => {
  if (connection.value === 'open') void flush();
});

// Another tab of this browser changed what waits.
if (typeof window !== 'undefined')
  addEventListener('storage', (ev: StorageEvent) => {
    if (ev.key?.startsWith('homesm.chat.')) waitingTick.value++;
  });

// Another person, or none: nothing of the one before stays in memory.
onPerson(() => {
  for (const [cv, e] of held) {
    e.copy.clear();
    forget(cv);
  }
  overview.value = target.value = chatCount.value = queueOf = draftsOf = undefined;
  clearTimeout(retryTimer);
  backoff = RETRY_MIN_MS;
  waitingTick.value++;
});
