// Chat in the rule editor (docs/contracts/rules.md, "Chat" and "Words stay
// where they were written"): whether the editor offers chat at all, the
// conversations the reader may name in a rule, the people and groups a rule
// may name, what a document's chat parts are called, and the words of the
// check's chat problems. Sentences read it at once; the pickers are in
// chat-steps.ts, loaded when first used.
// - With chat off, nothing of chat is offered; a document that uses chat
//   still shows what it holds, and can only be turned on or off, archived or
//   deleted (the editor says so in place of Save).
// - Only conversations the reader is in and the home is in are offered: Family
//   (`home`), the reader's group conversations with the home, and `any`. A
//   conversation the reader is not in is "a conversation you are not in",
//   kept by its id.
// - A person's words (`trigger.text`, a `reply_into`) are offered only where
//   the check takes them: a `send_message` into the very conversation they
//   came from, or anywhere when every conversation they can come from allows
//   passing them on. The check has the last word.
// - The conversations are the reader's own: read anew once another person
//   signs in.
import { effect, signal } from '@preact/signals';
import { request } from '../api/client';
import type { components } from '../api/schema';
import { groupName, groups, loadGroups } from '../people/groups';
import { people, session, system } from '../state/system';
import { list } from '../text/format';
import { t } from '../text/t';
import type { Node } from './doc';
import { doc } from './state';

type Summary = components['schemas']['ChatSummary'];
type Header = components['schemas']['ChatConversation'];

/** Conversations the editor reads at most: the overview's own limit (`ChatOverview.conversations`, 200). */
export const CONVERSATIONS_MAX = 200;
/** Headers asked for at once: only those of the conversations a problem of words names, to say who runs them. */
export const HEADERS_AT_ONCE = 4;
/** A message trigger's words: 1 to 10 texts of 1 to 40 characters (rules.md, "The trigger message"). */
export const WORDS_MAX = 10;
export const WORD_CHARS = 40;
/** `from` and `answer_from` name up to 20 people and groups, `mention` up to 10, `notify`'s `to` up to 20. */
export const FROM_MAX = 20;
export const MENTION_MAX = 10;
/** Up to 3 buttons, each label up to 30 characters. */
export const BUTTONS_MAX = 3;
export const LABEL_CHARS = 30;
/** A step's wait for an answer: at most 7 days. */
export const WAIT_MAX_S = 7 * 86400;

/** Chat is on in this home. */
export const chatOn = () => !!system.value?.chat;
/** Chat is on and this person has it: only then does the editor offer chat. */
export const chatHere = () => chatOn() && !!session.value?.chat;

/** A conversation the reader is in, as a rule names it. */
export interface Conv {
  /** The conversation's own id (cv_…). */
  id: string;
  /** How a rule names it: `home` for Family, else its id. */
  ref: string;
  name: string;
  /** The home is a member: only then may a rule name it. */
  home: boolean;
  /** What the home hears there, where it is a member. */
  hears?: 'mentions' | 'everything';
  /** "Automations may pass on what is written here." */
  passOn: boolean;
}

/** The reader's conversations; null until read. */
export const convs = signal<Conv[] | null>(null);
/** The last reading of them failed: their names are not known, and the editor offers to read them again. */
export const convsFailed = signal(false);
/** Who runs a conversation, by name, read from its header only when a problem of words names it. */
export const admins = signal<ReadonlyMap<string, string[]>>(new Map());
let reading: Promise<void> | undefined;
const askedHeads = new Set<string>();
// They are the reader's own: when they sign out or another person signs in, they are read anew.
let readFor = session.peek()?.person.id;
effect(() => {
  const p = session.value?.person.id;
  if (p === readFor) return;
  readFor = p;
  convs.value = null;
  reading = undefined;
  convsFailed.value = false;
  admins.value = new Map();
  askedHeads.clear();
});

const me = () => session.peek()?.person.id ?? '';

/** Names a conversation without one is called by: a few of its people's first names. */
const NAMES_SHOWN = 4;

/**
 * A trace step's note that holds what chat keeps from a reader outside its
 * conversation: `{"hidden":true}` (rules.md, "Traces"). A run's story and the
 * Flow view's past runs say it as "a message in a conversation you are not in".
 */
export function hiddenNote(note: string | undefined): boolean {
  if (!note?.startsWith('{')) return false;
  try {
    return (JSON.parse(note) as Node | null)?.hidden === true;
  } catch {
    return false;
  }
}

/**
 * A conversation's name for its reader, as chat's pages say it
 * (chat/names.ts, which stays in chat's own part): its own name, Family in
 * the reader's language, else the first names of the others in it.
 */
function nameOf(c: { kind: string; name?: string | null; people?: { id: string; name: string }[]; faces?: { id: string; name: string }[] }, who: string): string {
  if (c.name) return c.name;
  if (c.kind === 'home') return t('chat.family');
  const others = (c.people ?? c.faces ?? []).filter((p) => p.id !== who).map((p) => (c.kind === 'direct' ? p.name : p.name.split(/\s+/)[0] || p.name));
  return others.length ? list(others.slice(0, NAMES_SHOWN)) : t('chat.only_you');
}

/** A conversation as the overview sums it up: whether the home is in it, what it hears there and whether passing on is allowed come with it. */
function fromSummary(s: Summary): Conv {
  const family = s.kind === 'home';
  return {
    id: s.id,
    ref: family ? 'home' : s.id,
    name: nameOf(s, me()),
    home: family || !!s.home,
    hears: s.home_hears,
    passOn: !!s.pass_on,
  };
}

/** Reads the reader's conversations from the overview once (again with `force`); the people's groups with them. A reading that fails is said, and can be made again. */
export function loadConvs(force = false): Promise<void> {
  if (reading && !force) return reading;
  void loadGroups();
  // An answer that comes after another person signed in is the one before's: it is let go.
  const who = readFor;
  reading = (async () => {
    try {
      const list = (await request<Summary[]>('GET', '/chat/conversations', undefined, true)).slice(0, CONVERSATIONS_MAX);
      if (readFor !== who) return;
      convs.value = list.map(fromSummary);
      convsFailed.value = false;
    } catch {
      if (readFor !== who) return;
      // Not taken for "in none": what the document names stays as it is, its names unknown.
      convsFailed.value = true;
      reading = undefined;
    }
  })();
  return reading ?? Promise.resolve();
}

/** Who runs these conversations, from their headers, each read once, a few at a time; for the words of a problem that names them. */
async function loadAdmins(ids: string[]) {
  const ask = ids.filter((id) => !askedHeads.has(id) && !admins.peek().has(id));
  ask.forEach((id) => askedHeads.add(id));
  const who = readFor;
  for (let i = 0; i < ask.length && readFor === who; i += HEADERS_AT_ONCE) {
    const got = await Promise.all(
      ask.slice(i, i + HEADERS_AT_ONCE).map((id) =>
        request<Header>('GET', `/chat/conversations/${encodeURIComponent(id)}`, undefined, true)
          .then((h): [string, string[]] => [id, (h.people ?? []).filter((p) => p.admin).map((p) => p.name)])
          .catch((): [string, string[]] => [id, []]),
      ),
    );
    if (readFor === who) admins.value = new Map([...admins.peek(), ...got]);
  }
}

/** The conversation a rule names (`home`, a cv_ id), when the reader is in it. */
export const convOf = (ref: string | undefined): Conv | undefined => (ref ? convs.value?.find((c) => c.ref === ref || c.id === ref) : undefined);

/** A conversation as a rule names it, in words: Family, its name, "any of your conversations", "the conversation it was written in", or "a conversation you are not in". */
export function convName(ref: string | undefined): string {
  if (!ref) return t('ed.choose');
  if (ref === 'any') return t('ed.chat_any');
  if (ref === 'reply') return t('ed.chat_reply_here');
  // Read once, when a sentence first names one; after a reading that failed, only when asked again.
  if (convs.peek() === null && !convsFailed.peek() && chatOn()) void loadConvs();
  const c = convOf(ref);
  if (c) return c.name;
  if (ref === 'home') return t('chat.family');
  return convsFailed.value ? t('ed.chat_unknown') : convs.value ? t('ed.chat_not_in') : '…';
}

/** The conversations a rule may name: those the reader and the home are both in, Family first. */
export const convChoices = (): Conv[] => (convs.value ?? []).filter((c) => c.home).sort((a, b) => (a.ref === 'home' ? -1 : b.ref === 'home' ? 1 : 0));

/** A person (u_…) or a group of people (g_…) by name. */
export function whoName(id: string): string {
  if (id.startsWith('g_') && groups.peek() === null) void loadGroups();
  if (id.startsWith('g_')) return groupName(groups.value?.find((g) => g.id === id)) || id;
  return (people.value ?? []).find((p) => p.id === id)?.name ?? id;
}

/** People and groups as a line: "Amy or Kids". */
export const whoList = (ids: string[] | undefined, how: 'conjunction' | 'disjunction' = 'disjunction') => list((ids ?? []).map(whoName), how);

/** Whether a document uses chat: a message trigger, a wait for one, or a send_message. */
export function usesChat(d: unknown): boolean {
  let found = false;
  const walk = (x: unknown) => {
    if (found || !x || typeof x !== 'object') return;
    if (Array.isArray(x)) return x.forEach(walk);
    const n = x as Node;
    if (n.kind === 'message' || n.do === 'send_message') return void (found = true);
    Object.values(n).forEach(walk);
  };
  walk(d);
  return found;
}

/**
 * While chat is off, a document that uses chat can only be turned on or off,
 * archived or deleted: whether this one is held so, against the document as
 * it was saved (a change of `enabled` alone may be saved).
 */
export function chatHeld(d: unknown, saved?: unknown): boolean {
  if (chatOn() || !usesChat(d)) return false;
  const onOff = (x: unknown) => JSON.stringify({ ...(x as Node), enabled: undefined });
  return !saved || onOff(saved) !== onOff(d);
}

/** The message triggers of the document, a wait for one included. */
export function messageTriggers(d: Node): Node[] {
  const out: Node[] = ((d.when as Node[] | undefined) ?? []).filter((x) => x?.kind === 'message');
  const walk = (x: unknown) => {
    if (!x || typeof x !== 'object') return;
    if (Array.isArray(x)) return x.forEach(walk);
    const n = x as Node;
    if (n.do === 'wait_for' && n.trigger?.kind === 'message') out.push(n.trigger);
    Object.values(n).forEach(walk);
  };
  walk(d.then);
  walk(d.steps);
  return out;
}

/** The one conversation every message trigger of the rule names, when there is exactly one (`any` is none). */
export function triggerConv(d: Node): string | undefined {
  const ins = new Set(((d.when as Node[] | undefined) ?? []).filter((x) => x?.kind === 'message').map((x) => x.in as string));
  const [one] = ins;
  return ins.size === 1 && one !== 'any' ? one : undefined;
}

/** Whether every conversation a message trigger of the rule names lets automations pass on what is written there (`any` never does). */
export function triggersPassOn(d: Node): boolean {
  const ins = ((d.when as Node[] | undefined) ?? []).filter((x) => x?.kind === 'message').map((x) => x.in as string);
  return ins.length > 0 && ins.every((r) => r !== 'any' && !!convOf(r)?.passOn);
}

/** Operations whose result is true or false or a number: words read inside them go no further. */
const CLOSED = new Set(['eq', 'ne', 'lt', 'le', 'gt', 'ge', 'between', 'in', 'and', 'or', 'not', 'contains', 'starts_with', 'ends_with', 'length', 'add', 'sub', 'mul', 'div', 'min', 'max', 'abs', 'round', 'clamp']);

/** Where a variable's words come from: `trigger` (what was written), or the `to` of the send_message whose reply it holds. */
export function wordsVars(d: Node): Map<string, Set<string>> {
  const out = new Map<string, Set<string>>();
  const add = (v: string, from: Set<string>) => {
    const had = out.get(v)?.size ?? 0;
    const s = out.get(v) ?? new Set<string>();
    for (const f of from) s.add(f);
    if (s.size) out.set(v, s);
    return s.size !== had;
  };
  const origins = (e: unknown): Set<string> => {
    const s = new Set<string>();
    const walk = (x: unknown) => {
      if (!x || typeof x !== 'object') return;
      if (Array.isArray(x)) return x.forEach(walk);
      const n = x as Node;
      if (typeof n.op === 'string' && CLOSED.has(n.op)) return;
      if (n.trigger === 'text') s.add('trigger');
      if (typeof n.var === 'string') for (const f of out.get(n.var) ?? []) s.add(f);
      Object.values(n).forEach(walk);
    };
    walk(e);
    return s;
  };
  const setters: [string, () => Set<string>][] = [];
  const walk = (x: unknown) => {
    if (!x || typeof x !== 'object') return;
    if (Array.isArray(x)) return x.forEach(walk);
    const n = x as Node;
    if (n.do === 'send_message' && typeof n.reply_into === 'string') setters.push([n.reply_into, () => new Set([String(n.to)])]);
    if (n.do === 'set' && typeof n.variable === 'string') setters.push([n.variable, () => origins(n.value)]);
    if (n.for_each?.as) setters.push([n.for_each.as as string, () => origins(n.for_each.items)]);
    Object.values(n).forEach(walk);
  };
  walk(d.then);
  walk(d.steps);
  for (const v of (d.variables as Node[] | undefined) ?? []) if (v.initial) setters.push([v.name as string, () => origins(v.initial)]);
  // A fixed point: at most one pass more than there are setters, each pass adding at least one origin.
  for (let pass = 0; pass <= setters.length; pass++) if (!setters.map(([v, f]) => add(v, f())).some(Boolean)) break;
  return out;
}

/**
 * Whether words of an origin may go to a place: `to` a send_message's
 * conversation, or none for every other place that takes text. Words of the
 * trigger go to `reply`, or to the one conversation every message trigger
 * names; a reply's words go to the same `to` as the step that asked. Else
 * only where the conversations they come from allow passing them on.
 */
export function wordsMayGo(d: Node, origin: string, to?: string): boolean {
  if (origin === 'trigger') {
    if (to && (to === 'reply' || to === triggerConv(d))) return true;
    return triggersPassOn(d);
  }
  if (to && to === origin) return true;
  return origin === 'reply' ? triggersPassOn(d) : origin !== 'any' && !!convOf(origin)?.passOn;
}

/** The conversations the words of a document come from, as named in it. */
function wordSources(d: Node): string[] {
  const out = new Set<string>();
  const ins = ((d.when as Node[] | undefined) ?? []).filter((x) => x?.kind === 'message').map((x) => String(x.in));
  for (const origins of [new Set(['trigger']), ...wordsVars(d).values()])
    for (const o of origins) for (const c of o === 'trigger' || o === 'reply' ? ins : [o]) out.add(c);
  return [...out];
}

/** The send_message or message trigger (with `notify`, also a notification) a problem's place (a JSON Pointer) is in, if any. */
function chatNodeAt(at: string, notify = false): Node | undefined {
  let cur: unknown = doc.peek();
  let found: Node | undefined;
  for (const k of at.split('/').slice(1).map((x) => x.replace(/~1/g, '/').replace(/~0/g, '~'))) {
    cur = (cur as Node | undefined)?.[k];
    const n = cur as Node | undefined;
    if (n && typeof n === 'object' && (n.do === 'send_message' || n.kind === 'message' || (notify && n.do === 'notify'))) found = n;
  }
  return found;
}

/** Where the check names a conversation, or people and groups of people, in chat's trigger and step and in a notification's `to`. */
const NAMING = new Set(['to', 'in', 'mention', 'from', 'answer_from']);

/**
 * `wrong_type` in chat's words, by the place the check gives (its pointer):
 * in a recipe, a conversation or a group of people named (`/to`, `/in`,
 * `/mention/0`, `/from/0`, `/answer_from/0`), which a recipe may not; on a
 * send_message's `/reply_to` (or `/to`), a reply into another conversation;
 * on `/reply_to/step`, a step that writes no message here.
 */
function wrongType(at: string): string | undefined {
  const keys = at.split('/');
  const named = keys.at(/^\d+$/.test(keys.at(-1) ?? '') ? -2 : -1) ?? '';
  if (doc.peek().type === 'recipe' && NAMING.has(named) && chatNodeAt(at, true)) return t('problem.chat_recipe');
  if (chatNodeAt(at)?.do !== 'send_message') return undefined;
  if (named === 'reply_to' || named === 'to') return t('problem.chat_reply_elsewhere');
  if (keys.at(-2) === 'reply_to') return t('problem.chat_reply_to_step');
  return undefined;
}

/**
 * The check's chat problems in words a person understands, with what to do;
 * none for any other code. The codes the check shares with other steps
 * get chat's own words on a send_message: `wrong_type` by its
 * place (wrongType), `unknown_id` no message to reply to, `missing_argument`
 * a wait nothing can end, or answers without a wait.
 */
export function chatProblem(code: string, at = ''): string | undefined {
  if (code === 'chat_off') return t('problem.chat_off');
  if (code === 'not_member') return t('problem.not_member');
  if (code === 'wrong_type') return wrongType(at);
  if (code !== 'words_stay') {
    if (chatNodeAt(at)?.do !== 'send_message') return undefined;
    if (code === 'unknown_id' && !/\/(picture|actions)(\/|$)/.test(at)) return t('problem.chat_no_message');
    if (code === 'missing_argument') return t(chatNodeAt(at)?.wait ? 'problem.chat_wait_endless' : 'problem.chat_wait_missing');
    return undefined;
  }
  const from = wordSources(doc.peek());
  if (!from.length || from.includes('any')) return t('problem.words_stay_any');
  const known = from.map(convOf);
  if (known.some((c) => !c)) return t('problem.words_stay');
  const names = list(known.map((c) => c!.name));
  // Who runs them: their headers are read once, as a problem names them; "whoever runs it" until then.
  void loadAdmins(known.map((c) => c!.id));
  const who = [...new Set(known.flatMap((c) => admins.value.get(c!.id) ?? []))];
  return who.length ? t('problem.words_stay_in', { conversations: names, who: list(who, 'disjunction') }) : t('problem.words_stay_in_nobody', { conversations: names });
}
