// The page's copy of one conversation, and how what arrives is applied
// (docs/contracts/api.md, "Order, catching up, sending once"). Pure: it opens
// no connection and reads no clock. What it cannot do itself it answers as
// effects, which store.ts carries out on the one event connection: ask again
// from a number (`resync`), subscribe again for the full state (`reload`),
// tell the person the copy was loaded anew (`reset`), or that they are out.
//
// - A message is applied only when its `rev` is higher than the copy's, and
//   one id is one message.
// - A live change whose number is not above the last applied is dropped, and
//   is no hole; one that skips a number is held and the copy asks again from
//   its last number.
// - While an answer is awaited (the topic's state, a part of what changed),
//   live changes are held, and those above what the answer covers are
//   applied after it. An answer with `more` asks for its next part at once.
//   Numbers an answer covers count as received.
// - Another epoch, or `reset`, drops the copy; what its person wrote that the
//   home no longer has is handed back to be shown as "not sent".
// - While the person reads earlier pages (or a page around a message found),
//   the copy lets go of its newest end rather than of what is read: its limit
//   never stops scrolling up. Messages after its newest are then not taken,
//   though their numbers count as applied; when the person comes back to the
//   end, the copy asks with `since` from its newest place, which answers every
//   message written after it (a message's place is the number it was written
//   with), or loads the newest anew when more is missing than it may hold.
import type { ChatPerson, Change, Conversation, Message, Messages, Read } from './api';

/** Live changes held while an answer is awaited: the core itself holds at most 64 for a topic it reads from the disk before it tells it to load again. Beyond it the held ones are dropped and the copy asks again from its last number. */
export const HELD_MAX = 64;
/** Messages a copy holds: twenty pages of 50. Beyond it the oldest go, and are read again when scrolled to; while earlier pages are read, the newest go instead. */
export const MESSAGES_MAX = 1000;
/** Writers no longer here that a copy remembers: at most one a message of a page, and the home has at most 100 people. */
export const GONE_MAX = 100;
/** People shown writing at once: a conversation has at most the home's 100 people. */
export const TYPISTS_MAX = 100;
/** A writing mark is sent at most once in this long; the core drops one that comes sooner. */
export const TYPING_EVERY_MS = 3000;
/** No writing mark is sent, or passed, in a conversation of more people. */
export const TYPING_MEMBERS_MAX = 20;

/** Its people who are in it: a direct conversation's other person removed from the home (`gone`), or out of it while of the home (`out`), names it and counts nowhere. */
export const present = (h: Conversation) => h.people.filter((p) => !p.gone && !p.out);

export type Effect =
  /** Ask again for what changed after this number: a hole, or the next part of an answer with `more`. */
  | { kind: 'resync'; since: number }
  /** Subscribe to the topic again for its full state: the copy was dropped. */
  | { kind: 'reload' }
  /** The copy was dropped and loaded anew; `unsent` are its person's messages the home no longer has. */
  | { kind: 'reset'; unsent: Message[] }
  /** The person is out of the conversation: the copy, what waited and the unsent text go. */
  | { kind: 'out' };

/** What the copy waits for: nothing, the topic's full state, or what changed after its last number. */
type Asking = 'none' | 'full' | 'since';

export class Copy {
  /** The epoch of the chat file the copy was read from; undefined until the first state, and after it was dropped. */
  epoch: string | undefined;
  header: Conversation | undefined;
  /** The number the header was read at, so that an older header never replaces a newer one. */
  private headerSeq = -1;
  readonly messages = new Map<string, Message>();
  /** The last number applied: what `since` says. */
  last = 0;
  expiredBefore = 0;
  /** Older messages are left, to read a page at a time. */
  older = false;
  /** Newer messages are left: the copy let go of its newest end while earlier ones were read. */
  newer = false;
  readonly gone = new Map<string, ChatPerson>();
  /** The person is out of it: nothing more is applied. */
  out = false;
  /** Counts every change of the copy, for whatever draws it. */
  version = 0;
  private asking: Asking = 'none';
  private held: Change[] = [];
  /** Held changes were dropped beyond HELD_MAX: after the answer the copy asks again. */
  private overflow = false;
  private sorted: Message[] | undefined;
  /** The person's own messages of a copy dropped for another epoch, kept until the full state that follows says which the home still has. */
  private dropped: Message[] | undefined;

  constructor(
    readonly id: string,
    /** The person whose copy it is (`u_…`). */
    readonly me: string,
  ) {}

  /** Whether an answer is awaited. */
  get waiting(): boolean {
    return this.asking !== 'none';
  }

  /**
   * Called when the topic is subscribed (again): the number to send as
   * `since`, or undefined for the full state. What was held belongs to the
   * subscription before and is dropped.
   */
  subscribing(): number | undefined {
    this.held = [];
    this.overflow = false;
    // Coming back after being out starts with an empty copy.
    this.out = false;
    if (this.epoch === undefined) {
      this.asking = 'full';
      return undefined;
    }
    this.asking = 'since';
    return this.last;
  }

  /** The messages in the order of their places. */
  list(): Message[] {
    if (!this.sorted) this.sorted = [...this.messages.values()].sort((a, b) => a.place - b.place);
    return this.sorted;
  }

  /** The topic's state: its full state, the newest page after `reset`, or what changed after `since`. */
  state(a: Messages): Effect[] {
    if (this.out) return [];
    const since = this.asking === 'since' || (this.asking === 'none' && a.upto !== undefined);
    if (a.reset || !since) return this.full(a);
    if (a.epoch !== this.epoch) return this.drop(a.epoch);
    this.takeHeader(a.conversation);
    this.gonePeople(a);
    this.expire(a.expired_before ?? a.conversation.expired_before);
    for (const m of a.messages) this.put(m);
    const upto = a.upto ?? a.messages.reduce((n, m) => Math.max(n, m.rev), a.more ? this.last : a.conversation.seq);
    this.last = Math.max(this.last, upto);
    this.touch();
    if (a.more) return [this.resync()];
    this.asking = 'none';
    return this.release();
  }

  /** A page of older messages (or those around one), read over HTTP. */
  page(a: Messages): Effect[] {
    if (this.out || this.epoch === undefined) return [];
    if (a.reset || a.epoch !== this.epoch) return this.drop(a.epoch);
    this.takeHeader(a.conversation);
    this.gonePeople(a);
    this.expire(a.expired_before ?? a.conversation.expired_before);
    for (const m of a.messages) this.put(m, true);
    this.older = a.more;
    this.touch();
    return [];
  }

  /**
   * The page around a message (`around`), to show it: joined to what the
   * copy holds where the two meet, else in its place, the newer ones left.
   */
  around(a: Messages): Effect[] {
    if (this.out || this.epoch === undefined) return [];
    if (a.reset || a.epoch !== this.epoch) return this.drop(a.epoch);
    this.takeHeader(a.conversation);
    this.gonePeople(a);
    this.expire(a.expired_before ?? a.conversation.expired_before);
    const first = this.list()[0];
    const newest = this.list().at(-1);
    const pageFirst = a.messages[0];
    const pageLast = a.messages.at(-1);
    if (!pageFirst || !pageLast) return [];
    // While the newest end is let go, a page reaching past the newest held does not meet: those messages would not be taken.
    if (first && newest && pageLast.place >= first.place && (!this.newer || pageLast.place <= newest.place)) {
      // It meets what the copy holds: one run of places.
      for (const m of a.messages) this.put(m, true);
      if (pageFirst.place < first.place) this.older = a.more;
    } else {
      // Further back than the copy reaches: the page alone, the newer ones left to come back to.
      const leftNewer = this.newer || this.messages.size > 0;
      this.messages.clear();
      this.sorted = undefined;
      // The page is taken whole: the newer end is let go only once it stands.
      this.newer = false;
      for (const m of a.messages) this.put(m, true);
      this.older = a.more;
      this.newer = this.newer || leftNewer;
    }
    this.touch();
    return [];
  }

  /**
   * The person came back to the end after reading earlier pages: the messages
   * after the newest one held are asked for with `since` from its place, or the
   * newest loaded anew when more are missing than a copy holds.
   */
  back(): Effect[] {
    if (!this.newer || this.out || this.epoch === undefined) return [];
    this.newer = false;
    const top = this.list().at(-1)?.place ?? 0;
    this.touch();
    if (this.last - top > MESSAGES_MAX) return [this.reload()];
    // The copy has every change up to its newest place only: an answer in parts goes on from its own `upto`, never from a number beyond what it holds.
    this.last = top;
    this.asking = 'since';
    return [{ kind: 'resync', since: top }];
  }

  /** One message as a route answered it (written, edited, reacted to): applied by its `rev`, the numbering is the topic's. */
  answer(epoch: string, m: Message): Effect[] {
    if (this.out || this.epoch === undefined) return [];
    if (epoch !== this.epoch) return this.drop(epoch);
    if (this.put(m)) this.touch();
    return [];
  }

  /** One live change of the topic. */
  change(c: Change): Effect[] {
    if (this.out) return [];
    if (c.out) return this.leave();
    if (this.asking !== 'none') {
      this.hold(c);
      return [];
    }
    if (this.epoch === undefined) return [this.reload()];
    if (c.epoch !== this.epoch) return this.drop(c.epoch);
    if (c.seq <= this.last) return [];
    // A hole, or a message too large for the bus whose words are not here: ask again from the last number.
    if (c.seq > this.last + 1 || (c.size !== undefined && !c.message)) {
      this.hold(c);
      return [this.resync()];
    }
    if (c.conversation) this.takeHeader(c.conversation);
    if (c.expired_before !== undefined) this.expire(c.expired_before);
    if (c.message) this.put(c.message);
    this.last = c.seq;
    this.touch();
    return [];
  }

  /** The person is out: the last thing on the topic, or a subscription refused with `not_member`. */
  leave(): Effect[] {
    if (this.out) return [];
    this.clear();
    this.dropped = undefined;
    this.out = true;
    this.touch();
    return [{ kind: 'out' }];
  }

  /** A read mark (the message `read`): moves that person's mark forward, in this epoch only. */
  readMark(r: Read) {
    const h = this.header;
    if (!h || r.epoch !== this.epoch || this.out) return;
    const read = [...(h.read ?? [])];
    const i = read.findIndex((x) => x.person === r.by);
    if (i >= 0) {
      if (read[i]!.seq >= r.seq) return;
      read[i] = { person: r.by, seq: r.seq };
    } else read.push({ person: r.by, seq: r.seq });
    this.header = { ...h, read, ...(r.by === this.me && r.seq > (h.my_read ?? -1) ? { my_read: r.seq } : {}) };
    this.touch();
  }

  /** The person's own mark moved here: shown at once, before the core says so. */
  readHere(seq: number) {
    const h = this.header;
    if (!h || seq <= (h.my_read ?? -1)) return;
    this.header = { ...h, my_read: seq };
    this.touch();
  }

  /** Everything is forgotten: what was left out of the copy, or after the person is out. */
  clear() {
    this.epoch = undefined;
    this.header = undefined;
    this.headerSeq = -1;
    this.messages.clear();
    this.gone.clear();
    this.last = 0;
    this.expiredBefore = 0;
    this.older = false;
    this.newer = false;
    this.held = [];
    this.overflow = false;
    this.sorted = undefined;
  }

  // ---- inside

  private touch() {
    this.version++;
    this.sorted = undefined;
  }

  /**
   * A message as it is now, when its `rev` is higher than the one held. One
   * the copy does not hold, from before the oldest it holds while older ones
   * are left (an edit of an old message), is not taken: the copy stays one run
   * of places, and that message comes with its page when scrolled to. A page
   * of older messages (`page`) takes its own.
   */
  private put(m: Message, older = false): boolean {
    if (m.place < this.expiredBefore) return false;
    const old = this.messages.get(m.id);
    if (old && old.rev >= m.rev) return false;
    if (!old && !older && this.older) {
      const first = this.list()[0];
      if (first && m.place < first.place) return false;
    }
    // Newer than the newest held while the copy let go of its newest end: it comes when the person is back at the end.
    if (!old && this.newer) {
      const newest = this.list().at(-1);
      if (newest && m.place > newest.place) return false;
    }
    this.messages.set(m.id, m);
    if (this.messages.size > MESSAGES_MAX) {
      const sorted = [...this.messages.values()].sort((x, y) => x.place - y.place);
      // Reading earlier pages lets go of the newest end; anything else of the oldest.
      const out = older ? sorted.slice(MESSAGES_MAX) : sorted.slice(0, sorted.length - MESSAGES_MAX);
      for (const x of out) this.messages.delete(x.id);
      if (older) this.newer = true;
      else this.older = true;
    }
    this.sorted = undefined;
    return true;
  }

  private takeHeader(h: Conversation) {
    if (h.seq < this.headerSeq) return;
    this.header = h;
    this.headerSeq = h.seq;
  }

  private gonePeople(a: Messages) {
    for (const p of a.gone ?? []) {
      if (this.gone.size >= GONE_MAX && !this.gone.has(p.id)) break;
      this.gone.set(p.id, p);
    }
  }

  /** What the keeping time and the limits took away: everything from before this place. */
  private expire(before: number) {
    if (before <= this.expiredBefore) return;
    this.expiredBefore = before;
    for (const [id, m] of this.messages) if (m.place < before) this.messages.delete(id);
    this.sorted = undefined;
  }

  private hold(c: Change) {
    if (this.overflow) return;
    if (this.held.length >= HELD_MAX) {
      this.held = [];
      this.overflow = true;
      return;
    }
    this.held.push(c);
  }

  private resync(): Effect {
    this.asking = 'since';
    return { kind: 'resync', since: this.last };
  }

  private reload(): Effect {
    this.clear();
    this.asking = 'full';
    return { kind: 'reload' };
  }

  /** Applies what was held while the answer was awaited, those above it, in order. */
  private release(): Effect[] {
    if (this.overflow) {
      this.overflow = false;
      this.held = [];
      return [this.resync()];
    }
    const held = this.held.sort((a, b) => a.seq - b.seq);
    this.held = [];
    const out: Effect[] = [];
    for (const c of held) out.push(...this.change(c));
    return out;
  }

  /** The topic's full state, or the newest page after `reset`: the copy starts from it. */
  private full(a: Messages): Effect[] {
    const another = this.dropped !== undefined || (this.epoch !== undefined && a.epoch !== this.epoch);
    const effects: Effect[] = [];
    if (a.reset || another) effects.push({ kind: 'reset', unsent: another ? this.unsentIn(this.dropped ?? this.own(), a) : [] });
    this.dropped = undefined;
    this.clear();
    this.epoch = a.epoch;
    this.takeHeader(a.conversation);
    this.gonePeople(a);
    this.expire(a.expired_before ?? a.conversation.expired_before);
    for (const m of a.messages) this.put(m);
    this.last = a.conversation.seq;
    this.older = a.more;
    this.asking = 'none';
    this.touch();
    return [...effects, ...this.release()];
  }

  /** Another epoch than the copy's: dropped, and loaded again; the full state that follows tells the person. */
  private drop(epoch: string): Effect[] {
    if (this.epoch !== undefined && epoch !== this.epoch) this.dropped = this.own();
    return [this.reload()];
  }

  /** The person's own messages of the copy, which they sent with a key. */
  private own(): Message[] {
    return this.list().filter((m) => m.author.kind === 'person' && m.author.id === this.me && m.kind === 'text' && !!m.client_id && !m.removed);
  }

  /**
   * Of the person's own messages of a copy of another epoch, those the new
   * chat file no longer has (a restore): those whose key its newest page does
   * not hold, written since the oldest message of that page. What was written
   * before a file's first line is not handed back: an erase made the file
   * anew after it.
   */
  private unsentIn(own: Message[], a: Messages): Message[] {
    const keys = new Set(a.messages.map((m) => m.client_id).filter(Boolean));
    const oldest = a.messages.length ? a.messages.reduce((t, m) => (m.at < t ? m.at : t), a.messages[0]!.at) : '';
    return own.filter((m) => !keys.has(m.client_id) && m.at >= oldest);
  }
}

/** Who is writing in a conversation, each until the time the frame said. Times are the device's milliseconds, given by the caller. */
export class Typists {
  private until = new Map<string, number>();

  /** A writing mark: shown for `ttl` from `now`. */
  add(by: string, ttl: number, now: number) {
    if (this.until.size >= TYPISTS_MAX && !this.until.has(by)) return;
    this.until.set(by, now + Math.max(0, ttl));
  }

  /** A message from that person clears their mark. */
  clear(by: string): boolean {
    return this.until.delete(by);
  }

  /** Who writes at `now`; those whose time passed are forgotten. */
  who(now: number): string[] {
    for (const [p, u] of this.until) if (u <= now) this.until.delete(p);
    return [...this.until.keys()];
  }

  /** When the next mark ends, for an exact timer; undefined when none is shown. */
  next(): number | undefined {
    let n: number | undefined;
    for (const u of this.until.values()) if (n === undefined || u < n) n = u;
    return n;
  }
}

/** Lets something happen at most once in `every` milliseconds. */
export class Pace {
  private lastAt = -Infinity;
  constructor(private readonly every: number) {}
  may(now: number): boolean {
    if (now - this.lastAt < this.every) return false;
    this.lastAt = now;
    return true;
  }
}
