// What the person writes waits here until the home has it (docs/
// development/ui.md, "Chat"): kept in the browser's local storage, text only,
// at most 100 messages for 7 days, each with its key (128 random bits) and
// the time it was written. Every message goes through it, so a page closed
// or a connection lost meanwhile loses nothing; they go in the order they
// were written. Only a message that waited on the device carries how long it
// waited (`waited`): one written while the home could not be reached, one
// that a try did not leave with the home, and one first tried a second or
// more after it was written (behind another, or after the page was closed);
// one sent at once carries none, and shows its time alone.
//
// - No answer, a fault of the hub (5xx) and "too many" (429) are not
//   refusals: the same message goes again with the same key, and nothing
//   after it goes first.
// - A sign-in that ended (401), the person's hours (`outside_hours`) and the
//   home network only (`home_network_only`) are no refusals either: the
//   messages wait, and go when the event connection opens again, which is
//   after the person is signed in or allowed again. The queue is the person's
//   own (store.ts keeps one for each home and person), so another person
//   signing in on this browser never sends it.
// - Any other refusal leaves that message "not sent", to send again or
//   discard, and the rest go on; a waiting reply to a message that was
//   refused is held as "not sent" too. Once that message is discarded, or the
//   home has not the message a reply names (a chat file restored since), the
//   reply goes as a message of its own.
// - A message leaves only when the home has it, when the person discards it,
//   or when the person is out of its conversation, which they are told: also
//   when the home answers a message with `not_member`.
//
// The storage, the sending and the clock are given, so that tests drive it.
import { ApiError } from '../api/client';
import { bare, type MessageAnswer, type Part } from './api';

/** Messages that wait at most. */
export const QUEUE_MAX = 100;
/** How long a message may wait: the core takes `waited` up to 7 days. Past it a message is "not sent". */
export const WAIT_MAX_MS = 7 * 24 * 3600_000;
/** A message's words at most, as the core takes them. */
export const TEXT_MAX = 4000;
/** A message's parts at most, as the core takes them. */
export const PARTS_MAX = 50;
/** An answer awaited this long counts as no answer: the same message goes again with its key. */
export const SEND_TIMEOUT_MS = 30_000;
/** A message first tried this long after it was written waited on the device: behind another, or after the page was closed. Sooner it went at once. */
export const AT_ONCE_MS = 1000;
/** Unsent texts kept: one for each conversation, and a home has at most 200. */
export const DRAFTS_MAX = 200;

export type Why =
  /** The home refused it: the API's error code. */
  | string
  /** A reply to a message that was not sent. */
  | 'reply'
  /** It waited longer than 7 days. */
  | 'old'
  /** The home no longer has it: its chat file was restored or made anew (`reset`). */
  | 'reset';

/** Where a message written at a wall panel was written, as the API takes it (`ChatMessageNew.via`). */
export interface Via {
  panel: string;
  as?: string;
}

const PANEL = /^pn_[a-z0-9_]{1,62}$/;
const PERSON = /^u_[a-z0-9_]{1,62}$/;
/** A kept `via`, as far as it is one. */
const viaOf = (v: unknown): Via | undefined => {
  const x = v as Partial<Via> | undefined;
  if (!x || typeof x.panel !== 'string' || !PANEL.test(x.panel)) return undefined;
  return typeof x.as === 'string' && PERSON.test(x.as) ? { panel: x.panel, as: x.as } : { panel: x.panel };
};

export interface Waiting {
  /** Its key: 32 hexadecimal digits, 128 random bits (`client_id`). */
  key: string;
  /** The conversation (`cv_…`). */
  cv: string;
  /** The kinds a person writes: `text`, `person`, `group`, `everyone`, `home`, `link`. */
  parts: Part[];
  reply_to?: string;
  /** A reply to a message that waits here too, by its key; once that one is stored, `reply_to` names it. */
  reply_to_key?: string;
  /** When it was written, by the device's clock (milliseconds). */
  written: number;
  /** It waited on the device: written while the home could not be reached, or a try did not leave it with the home. */
  late?: true;
  /** Written at a wall panel: the panel and the member chosen at "Who is writing?" (`as`), left out for Someone. */
  via?: Via;
  state: 'waiting' | 'not_sent';
  why?: Why;
}

/** Where the waiting messages are kept: the browser's local storage, or a test's. */
export interface Shelf {
  get(): string | null;
  set(v: string): void;
}

/** What one try to send ended in: sent, refused, or to try again (after `after` milliseconds, when the core said; `held`: only once the person may use the home again). */
export type Tried = { sent: true } | { refused: true } | { again: true; after?: number; held?: true };

/** A key of 128 random bits, in 32 hexadecimal digits. */
export function newKey(): string {
  const b = new Uint8Array(16);
  crypto.getRandomValues(b);
  return [...b].map((x) => x.toString(16).padStart(2, '0')).join('');
}

/** How long a message waited, as the API takes it (ISO 8601), whole seconds, never below 0. */
export const waitedText = (ms: number) => `PT${Math.max(0, Math.floor(ms / 1000))}S`;

/** Whether an error is no answer, a fault of the hub or "too many": then the same message goes again. */
export function tryAgain(e: unknown): boolean {
  if (!(e instanceof ApiError)) return true;
  return e.code === 'network' || e.status === 0 || e.status >= 500 || e.status === 429;
}

/** Whether an error says the person may not use the home now (their sign-in ended, their hours, the home network only): what waits goes once they may again. */
export function heldBack(e: unknown): boolean {
  return e instanceof ApiError && (e.status === 401 || e.code === 'unauthorized' || e.code === 'outside_hours' || e.code === 'home_network_only');
}

const KEY = /^[0-9a-f]{32}$/;
const CV = /^cv_[a-z0-9]{1,30}$/;

/** What was kept, as far as it is a list of waiting messages; anything else is left out. */
function parse(raw: string | null): Waiting[] {
  if (!raw) return [];
  let v: unknown;
  try {
    v = JSON.parse(raw);
  } catch {
    return [];
  }
  if (!Array.isArray(v)) return [];
  const out: Waiting[] = [];
  for (const w of v as Partial<Waiting>[]) {
    if (out.length >= QUEUE_MAX) break;
    if (!w || typeof w.key !== 'string' || !KEY.test(w.key) || typeof w.cv !== 'string' || !CV.test(w.cv)) continue;
    if (!Array.isArray(w.parts) || typeof w.written !== 'number') continue;
    out.push({ key: w.key, cv: w.cv, parts: w.parts, written: w.written, state: w.state === 'not_sent' ? 'not_sent' : 'waiting', ...(w.late === true ? { late: true as const } : {}), ...(w.why ? { why: String(w.why) } : {}), ...(typeof w.reply_to === 'string' ? { reply_to: w.reply_to } : {}), ...(typeof w.reply_to_key === 'string' ? { reply_to_key: w.reply_to_key } : {}), ...(viaOf(w.via) ? { via: viaOf(w.via) } : {}) });
  }
  return out;
}

export interface Sending {
  /** Sends one message with its key and, when it waited on the device, how long it waited; answers what the home stored. */
  send(w: Waiting, waited?: string): Promise<MessageAnswer>;
  /** The home has it. */
  sent?(w: Waiting, a: MessageAnswer): void;
  /** The home refused it: it stays, "not sent". */
  refused?(w: Waiting, e: unknown): void;
  /** The home answered `not_member`: the person is out of its conversation, and what waited there goes. */
  out?(w: Waiting): void;
  /** Something in the queue changed, for whatever shows it. */
  changed?(): void;
}

export class Queue {
  private busy = false;

  constructor(
    private readonly shelf: Shelf,
    private readonly to: Sending,
  ) {}

  /** Every message that waits or was not sent, in the order written; of one conversation when named. */
  list(cv?: string): Waiting[] {
    const all = parse(this.shelf.get());
    return cv ? all.filter((w) => w.cv === cv) : all;
  }

  /**
   * Adds a message, written now: answers it, or why it cannot wait: `full`
   * (100 wait already), `storage` (the browser keeps nothing), `long` (more
   * than a message may hold). `away`: the home cannot be reached now, so it
   * waits on the device.
   */
  add(cv: string, parts: Part[], now: number, more?: { to?: string; key?: string; via?: Via; away?: boolean }, key = newKey()): Waiting | 'full' | 'storage' | 'long' {
    // Characters as the core counts them: an emoji of two UTF-16 units is one.
    const words = parts.reduce((n, p) => n + (p.text ? [...p.text].length : 0), 0);
    if (parts.length > PARTS_MAX || words > TEXT_MAX) return 'long';
    const all = this.list();
    if (all.length >= QUEUE_MAX) return 'full';
    const w: Waiting = { key, cv, parts, written: now, state: 'waiting', ...(more?.away ? { late: true as const } : {}), ...(more?.to ? { reply_to: more.to } : {}), ...(more?.key ? { reply_to_key: more.key } : {}), ...(more?.via ? { via: more.via } : {}) };
    if (!this.save([...all, w])) return 'storage';
    return w;
  }

  /** Keeps messages the home no longer has (after `reset`) as "not sent", with their keys. */
  keepUnsent(cv: string, items: { key: string; parts: Part[]; reply_to?: string; written: number }[]) {
    const all = this.list();
    const known = new Set(all.map((w) => w.key));
    for (const i of items) {
      if (all.length >= QUEUE_MAX) break;
      if (known.has(i.key)) continue;
      all.push({ key: i.key, cv, parts: i.parts, written: i.written, state: 'not_sent', why: 'reset', late: true, ...(i.reply_to ? { reply_to: i.reply_to } : {}) });
    }
    this.save(all);
  }

  /** Sends one that was not sent again, now; it waits again in its place in the order. */
  again(key: string, now: number) {
    const all = this.list();
    const w = all.find((x) => x.key === key);
    if (!w || w.state !== 'not_sent') return;
    w.state = 'waiting';
    delete w.why;
    // One that was too old counts from now: its words were seen again.
    if (now - w.written > WAIT_MAX_MS) w.written = now;
    this.save(all);
  }

  /** Discards one: the person chose to. A reply waiting to it, or held because it was not sent, waits again and goes as a message of its own. */
  discard(key: string) {
    const all = this.list();
    const rest = all.filter((w) => w.key !== key);
    for (const w of rest)
      if (w.reply_to_key === key) {
        delete w.reply_to_key;
        if (w.why === 'reply') {
          w.state = 'waiting';
          delete w.why;
        }
      }
    if (rest.length !== all.length) this.save(rest);
  }

  /** Drops what waited in a conversation: the person is out of it. Answers how many there were. */
  dropConversation(cv: string): number {
    const all = this.list();
    const rest = all.filter((w) => w.cv !== cv);
    if (rest.length !== all.length) this.save(rest);
    return all.length - rest.length;
  }

  /**
   * Sends what waits, in order, until one must be tried again or none is
   * left: answers `undefined` when none waits, else when to try again
   * (milliseconds, when the core said, or `null` for "when the home answers";
   * `held`: only when the event connection opens again).
   */
  async flush(now: () => number): Promise<{ after: number | null; held?: true } | undefined> {
    if (this.busy) return undefined;
    this.busy = true;
    try {
      for (;;) {
        const all = this.list();
        const w = all.find((x) => x.state === 'waiting');
        if (!w) return undefined;
        const parent = w.reply_to_key ? all.find((x) => x.key === w.reply_to_key) : undefined;
        if (parent && parent.state === 'not_sent') {
          this.mark(w.key, 'reply');
          continue;
        }
        const waited = now() - w.written;
        if (waited > WAIT_MAX_MS) {
          this.mark(w.key, 'old');
          continue;
        }
        // Sent at once, it says no wait: the hub then shows its time alone.
        const tried = await this.one(w, w.late || waited >= AT_ONCE_MS ? waitedText(waited) : undefined);
        if ('again' in tried) {
          this.markLate(w.key);
          return { after: tried.after ?? null, ...(tried.held ? { held: true as const } : {}) };
        }
      }
    } finally {
      this.busy = false;
    }
  }

  private async one(w: Waiting, waited: string | undefined): Promise<Tried> {
    let a: MessageAnswer;
    try {
      a = await answerWithin(this.to.send(w, waited), SEND_TIMEOUT_MS);
    } catch (e) {
      if (heldBack(e)) return { again: true, held: true };
      if (tryAgain(e)) return { again: true, ...(e instanceof ApiError && e.retryAfter ? { after: e.retryAfter * 1000 } : {}) };
      if (e instanceof ApiError && e.code === 'not_member') {
        this.to.out?.(w);
        this.dropConversation(w.cv);
        return { refused: true };
      }
      // The message it replies to is not there: it goes again at once, without it.
      if (e instanceof ApiError && e.field === '/reply_to' && w.reply_to) {
        const all = this.list();
        for (const x of all)
          if (x.key === w.key) {
            delete x.reply_to;
            x.late = true;
          }
        this.save(all);
        return { refused: true };
      }
      this.mark(w.key, e instanceof ApiError ? e.code : 'internal');
      this.to.refused?.(w, e);
      return { refused: true };
    }
    // Stored: it leaves; a reply waiting to it names it by its id from now on.
    const rest: Waiting[] = [];
    for (const x of this.list()) {
      if (x.key === w.key) continue;
      if (x.reply_to_key === w.key) {
        delete x.reply_to_key;
        x.reply_to = a.message.id;
      }
      rest.push(x);
    }
    this.save(rest);
    this.to.sent?.(w, a);
    return { sent: true };
  }

  private mark(key: string, why: Why) {
    const all = this.list();
    const w = all.find((x) => x.key === key);
    if (!w) return;
    w.state = 'not_sent';
    w.why = why;
    w.late = true;
    this.save(all);
  }

  /** A try did not leave it with the home: it waits on the device. */
  private markLate(key: string) {
    const all = this.list();
    const w = all.find((x) => x.key === key);
    if (!w || w.late) return;
    w.late = true;
    this.save(all);
  }

  private save(all: Waiting[]): boolean {
    try {
      this.shelf.set(JSON.stringify(all));
    } catch {
      return false;
    }
    this.to.changed?.();
    return true;
  }
}

/** The answer, or no answer (`network`) once `ms` passed. */
function answerWithin<T>(p: Promise<T>, ms: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<never>((_, no) => (timer = setTimeout(() => no(new ApiError(0, 'network')), ms)));
  return Promise.race([p, late]).finally(() => clearTimeout(timer));
}

/** The body of a message, as the API takes it: `waited` only for one that waited on the device. */
export function messageOf(w: Waiting, waited?: string) {
  return {
    client_id: w.key,
    parts: bare(w.parts),
    ...(waited ? { waited } : {}),
    ...(w.reply_to ? { reply_to: w.reply_to } : {}),
    ...(w.reply_to_key ? { reply_to_key: w.reply_to_key } : {}),
    ...(w.via ? { via: w.via } : {}),
  };
}

/** The unsent text of each conversation, kept on the device. */
export class Drafts {
  constructor(private readonly shelf: Shelf) {}

  private all(): Record<string, string> {
    try {
      const v = JSON.parse(this.shelf.get() ?? '{}') as unknown;
      return v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, string>) : {};
    } catch {
      return {};
    }
  }

  get(cv: string): string {
    const v = this.all()[cv];
    return typeof v === 'string' ? v : '';
  }

  /** Keeps the text (empty: forgets it); the oldest kept goes beyond 200 conversations. */
  set(cv: string, text: string) {
    const all = this.all();
    delete all[cv];
    if (text) all[cv] = text.slice(0, TEXT_MAX);
    const keys = Object.keys(all);
    for (const k of keys.slice(0, Math.max(0, keys.length - DRAFTS_MAX))) delete all[k];
    try {
      this.shelf.set(JSON.stringify(all));
    } catch {
      /* storage may be off: the text lasts while the page is open */
    }
  }

  delete(cv: string): boolean {
    const had = this.get(cv) !== '';
    if (had) this.set(cv, '');
    return had;
  }
}

/** A shelf in the browser's local storage; reading or writing fails quietly when storage is off. */
export function localShelf(key: string): Shelf {
  return {
    get() {
      try {
        return localStorage.getItem(key);
      } catch {
        return null;
      }
    },
    set(v: string) {
      localStorage.setItem(key, v);
    },
  };
}
