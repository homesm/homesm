// The pickers of chat's trigger and step (docs/contracts/rules.md, "Chat"),
// loaded when one is first changed: which conversation, who writes or whose
// answer counts, the words, the message's text with values in it, what it
// replies to, its buttons, how long it waits and where the answers go.
// Every list offers only what the check takes: conversations the reader and
// the home are both in, people and groups of the home, and what someone
// wrote only where it may go (chat.ts).
import { groupName, groups, loadGroups } from '../people/groups';
import { people } from '../state/system';
import { toast } from '../state/toasts';
import { isoSeconds } from '../text/format';
import { t } from '../text/t';
import { BUTTONS_MAX, convChoices, convsFailed, FROM_MAX, LABEL_CHARS, loadConvs, MENTION_MAX, triggerConv, WAIT_MAX_S, WORD_CHARS, WORDS_MAX } from './chat';
import { get, newId, set, type Expr, type Node, type Path } from './doc';
import type { Choice } from './home';
import { pick } from './pick';
import { insertables, textParts, textShown, toTextParts } from './say';
import { doc, edit, replace, routines } from './state';

/** A message is at most 4,000 characters (rules.md, "The step send_message"). */
export const MESSAGE_CHARS = 4000;
/** And at most 20 parts of text and values. */
export const MESSAGE_PARTS = 20;

/** The home's groups of people that the reader sees, as choices. */
export function groupChoices(): Choice<string>[] {
  if (groups.peek() === null) void loadGroups();
  return (groups.value ?? []).map((g) => ({ label: groupName(g), group: t('ed.chat_groups'), data: g.id }));
}

/** The conversation a trigger hears (`in`) or a step writes in (`to`). */
export async function askConv(p: Path, field: 'in' | 'to'): Promise<boolean> {
  await loadConvs();
  // Not read: nothing is offered as if there were none; the editor offers to read them again.
  if (convsFailed.peek()) {
    toast({ tone: 'warn', text: t('ed.chat_unread') });
    return false;
  }
  const d = doc.peek();
  const items: Choice<string>[] = convChoices().map((c) => ({ label: c.name, data: c.ref }));
  if (field === 'in') items.push({ label: t('ed.chat_any'), data: 'any', sub: t('ed.chat_any_sub') });
  // `reply`: only in a rule a message can start.
  else if (d.type === 'rule' && ((d.when as Node[] | undefined) ?? []).some((x) => x.kind === 'message')) items.push({ label: t('ed.chat_reply_here'), data: 'reply' });
  if (!items.length) {
    toast({ tone: 'info', text: t('ed.chat_none_offered') });
    return false;
  }
  const v = await pick<string>({ kind: 'list', title: t('ed.chat_which'), items, current: get(d, [...p, field]) });
  if (v === undefined) return false;
  let next = set(doc.peek(), [...p, field], v);
  // A reply to the message that started the run goes only into its own conversation.
  const s = get(next, p) as Node;
  if (field === 'to' && s.reply_to === 'trigger' && v !== 'reply' && v !== triggerConv(next as Node)) next = set(next, [...p, 'reply_to'], undefined);
  replace(next);
  return true;
}

const WHO_MAX: Record<string, number> = { from: FROM_MAX, mention: MENTION_MAX, answer_from: FROM_MAX };
const WHO_TITLE = { from: 'ed.chat_who_writes', mention: 'ed.chat_mention_title', answer_from: 'ed.chat_who_counts' } as const;

/** Who writes (`from`), who is mentioned (`mention`) or whose answer counts (`answer_from`): each person or group chosen is added, chosen again taken off. */
export async function askWho(p: Path, field: 'from' | 'mention' | 'answer_from') {
  const cur = get(doc.peek(), [...p, field]) as string[] | string | undefined;
  const chosen = Array.isArray(cur) ? cur : [];
  const mark = (c: Choice<string>): Choice<string> => (chosen.includes(c.data) ? { ...c, sub: t('ed.chat_chosen') } : c);
  const first: Choice<string>[] =
    field === 'from'
      ? [{ label: t('ed.msg_someone'), data: '' }]
      : field === 'mention'
        ? [{ label: t('ed.chat_mention_none'), data: '' }, { label: t('ed.msg_mention_everyone'), data: 'everyone' }]
        : [{ label: t('ed.chat_counts_default'), data: '' }];
  const items = [...first, ...(people.value ?? []).map((x) => mark({ label: x.name, group: t('ed.who_group_people'), data: x.id })), ...groupChoices().map(mark)];
  const v = await pick<string>({ kind: 'list', title: t(WHO_TITLE[field]), items, current: Array.isArray(cur) ? undefined : (cur ?? '') });
  if (v === undefined) return;
  if (v === '' || v === 'everyone') return edit([...p, field], v || undefined);
  const next = toggled(chosen, v, WHO_MAX[field]!);
  if (!next) return void toast({ tone: 'info', text: t('ed.chat_too_many', { count: WHO_MAX[field]! }) });
  edit([...p, field], next.length ? next : undefined);
}

/** A list with an id added, or taken off when it is in it; null when adding goes past `max`. */
export function toggled(list: string[], id: string, max: number): string[] | null {
  if (list.includes(id)) return list.filter((x) => x !== id);
  return list.length >= max ? null : [...list, id];
}

/** The words a message must have: how they match, then the words, one on each line. */
export async function askWords(p: Path) {
  const cur = get(doc.peek(), [...p, 'words']) as Node | undefined;
  const now = cur ? (['contains', 'starts_with', 'equals'] as const).find((k) => Array.isArray(cur[k])) : undefined;
  const how = await pick<string>({
    kind: 'list',
    title: t('ed.chat_words_how'),
    current: now ?? '',
    items: [
      { label: t('ed.msg_any_words'), data: '' },
      { label: t('ed.chat_words_contains'), data: 'contains' },
      { label: t('ed.chat_words_starts_with'), data: 'starts_with' },
      { label: t('ed.chat_words_equals'), data: 'equals' },
    ],
  });
  if (how === undefined) return;
  if (!how) return edit([...p, 'words'], undefined);
  const text = await pick<string>({
    kind: 'text',
    title: t('ed.chat_words_title'),
    multiline: true,
    value: now ? (cur![now] as string[]).join('\n') : '',
    hint: t('ed.chat_words_hint', { count: WORDS_MAX, chars: WORD_CHARS }),
    test: (s) => (wordLines(s) ? null : t('ed.chat_words_bad', { count: WORDS_MAX, chars: WORD_CHARS })),
  });
  const lines = text === undefined ? null : wordLines(text);
  if (lines) edit([...p, 'words'], { [how]: lines });
}

/** Words, one on each line: 1 to 10 of 1 to 40 characters, none only spaces; null when they do not fit. */
export function wordLines(s: string): string[] | null {
  const lines = s.split(/\r?\n/).map((x) => x.trim()).filter(Boolean);
  if (!lines.length || lines.length > WORDS_MAX || lines.some((x) => [...x].length > WORD_CHARS)) return null;
  return lines;
}

/** With a picture, without one, or either. */
export async function askWithPicture(p: Path) {
  const cur = get(doc.peek(), [...p, 'with_picture']) as boolean | undefined;
  const v = await pick<string>({
    kind: 'list',
    title: t('ed.chat_picture_title'),
    current: cur === undefined ? '' : String(cur),
    items: [
      { label: t('ed.chat_picture_either'), data: '' },
      { label: t('ed.msg_with_picture'), data: 'true' },
      { label: t('ed.msg_without_picture'), data: 'false' },
    ],
  });
  if (v !== undefined) edit([...p, 'with_picture'], v ? v === 'true' : undefined);
}

/** The message's text, with values in it: what someone wrote only where it may go. */
export async function askMessage(p: Path) {
  const { parseExprText: pe } = await import('./parse');
  const s = get(doc.peek(), p) as Node;
  const v = await pick<string>({ kind: 'text', title: t('ed.message'), value: textParts(s.text), multiline: true, hint: t('ed.chat_message_hint'), test: (x) => messageCheck(x, pe), values: insertables(s.to as string | undefined) });
  if (v === undefined) return;
  const r = toTextParts(v, pe);
  if (!('error' in r)) edit([...p, 'text'], r);
}

/** Why a message's text cannot be taken, or null: empty, over 4,000 characters, over 20 parts, or a value that does not read. */
export function messageCheck(x: string, pe: (s: string) => { expr: Expr } | { error: string }): string | null {
  if (!x.trim()) return t('flow.required');
  if ([...x].length > MESSAGE_CHARS) return t('ed.chat_message_long', { count: MESSAGE_CHARS });
  const r = toTextParts(x, pe);
  if ('error' in r) return r.error;
  return r.length > MESSAGE_PARTS ? t('ed.chat_message_parts', { count: MESSAGE_PARTS }) : null;
}

/** What the message replies to: nothing, the message that started the run, or a message an earlier step of this rule wrote in the same conversation. */
export async function askReplyTo(p: Path) {
  const d = doc.peek();
  const s = get(d, p) as Node;
  const items: Choice<unknown>[] = [{ label: t('ed.chat_reply_to_none'), data: '' }];
  const one = ((d.when as Node[] | undefined) ?? []).filter((x) => x.kind === 'message').map((x) => x.in as string);
  if (one.length && (s.to === 'reply' || (new Set(one).size === 1 && one[0] === s.to && s.to !== 'any'))) items.push({ label: t('ed.msg_reply_to_trigger'), data: 'trigger' });
  const walk = (x: unknown) => {
    if (!x || typeof x !== 'object') return;
    if (Array.isArray(x)) return x.forEach(walk);
    const n = x as Node;
    if (n.do === 'send_message' && n !== s && n.to === s.to && typeof n.id === 'string') items.push({ label: t('ed.msg_reply_to_step', { text: textShown(n.text) }), data: { step: n.id } });
    Object.values(n).forEach(walk);
  };
  walk([d.then, d.steps]);
  const v = await pick<unknown>({ kind: 'list', title: t('ed.chat_reply_to_title'), items, current: s.reply_to ?? '' });
  if (v !== undefined) edit([...p, 'reply_to'], v || undefined);
}

/**
 * An answer's id from its button's words, from their Latin letters and digits,
 * beginning at the first letter ("In an hour" → in_an_hour, "30 min" → min);
 * words without a Latin letter give answer, answer_2. Unique among the step's
 * buttons, as the schema takes it (^[a-z][a-z0-9_]{0,31}$).
 */
export function answerId(label: string, used: string[]): string {
  const base =
    label
      .normalize('NFKD')
      .replace(/\p{M}+/gu, '')
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '_')
      .replace(/^[^a-z]+/, '')
      .slice(0, 28)
      .replace(/_+$/, '') || 'answer';
  if (!used.includes(base)) return base;
  for (let i = 2; ; i++) if (!used.includes(`${base}_${i}`)) return `${base}_${i}`;
}

/** Why a button's words cannot be taken, or null: none, or more than 30 characters. */
export const labelProblem = (x: string): string | null => (!x.trim() ? t('flow.required') : [...x.trim()].length > LABEL_CHARS ? t('ed.chat_label_long', { count: LABEL_CHARS }) : null);

/** Whether a wait for an answer fits: more than nothing, at most 7 days. */
export const waitOk = (iso: string): boolean => isoSeconds(iso) > 0 && isoSeconds(iso) <= WAIT_MAX_S;

/** The buttons: take one off, or add one (its words, then whether it gives an answer or runs a routine), up to 3. */
export async function askButtons(p: Path) {
  const s = get(doc.peek(), p) as Node;
  const acts = ((s.actions as Node[] | undefined) ?? []).slice();
  const items: Choice<number>[] = acts.map((a, i) => ({ label: t('ed.chat_button_off', { label: a.label as string }), data: i }));
  // A button that runs a routine: which routine, again or for the first time (a ready-made rule leaves it blank).
  acts.forEach((a, i) => typeof a.routine === 'string' && items.unshift({ label: t('ed.chat_button_routine_of', { label: a.label as string }), data: BUTTONS_MAX + i }));
  if (acts.length < BUTTONS_MAX) items.unshift({ label: t('ed.menu_msg_button'), data: -1 });
  const v = acts.length ? await pick<number>({ kind: 'list', title: t('ed.chat_buttons_title'), items }) : -1;
  if (v === undefined) return;
  if (v >= BUTTONS_MAX) {
    const r = await pick<string>({ kind: 'list', title: t('ed.which_routine'), items: routines.value.map((x) => ({ label: x.name as string, data: x.id as string })), current: acts[v - BUTTONS_MAX]!.routine });
    if (r) edit([...p, 'actions', v - BUTTONS_MAX, 'routine'], r);
    return;
  }
  if (v >= 0) {
    acts.splice(v, 1);
    return edit([...p, 'actions'], acts.length ? acts : undefined);
  }
  const label = await pick<string>({ kind: 'text', title: t('ed.button_label'), value: '', test: labelProblem });
  if (!label?.trim()) return;
  const does = await pick<string>({ kind: 'list', title: t('ed.chat_button_does'), items: [{ label: t('ed.chat_button_answer'), data: 'answer' }, { label: t('ed.chat_button_routine'), data: 'routine', sub: t('ed.chat_button_routine_sub') }] });
  if (!does) return;
  const words = label.trim();
  if (does === 'routine') {
    const r = await pick<string>({ kind: 'list', title: t('ed.which_routine'), items: routines.value.map((x) => ({ label: x.name as string, data: x.id as string })) });
    if (!r) return;
    acts.push({ label: words, routine: r });
  } else acts.push({ label: words, answer: answerId(words, acts.map((a) => a.answer as string).filter(Boolean)) });
  edit([...p, 'actions'], acts);
}

/** How long it waits for the first answer: at most 7 days. */
export async function askWait(p: Path) {
  const cur = get(doc.peek(), [...p, 'wait']) as string | undefined;
  const v = await pick<string>({ kind: 'duration', title: t('ed.chat_wait_title'), value: cur ?? 'PT30M' });
  if (v === undefined) return;
  if (!waitOk(v)) return void toast({ tone: 'info', text: t('ed.chat_wait_long') });
  edit([...p, 'wait'], v);
}

/** No wait: and with it no answers to keep. */
export function dropWait(p: Path) {
  let d = doc.peek();
  for (const k of ['wait', 'answer_into', 'answered_by_into', 'reply_into', 'answer_from']) d = set(d, [...p, k], undefined);
  replace(d);
}

const INTO_BASE: Record<string, string> = { answer_into: 'answer', answered_by_into: 'who', reply_into: 'words' };

/** Where an answer is kept: the answer, who gave it, or a reply in words; keeping one starts a wait of 30 minutes when there is none. */
export async function askInto(p: Path, field: 'answer_into' | 'answered_by_into' | 'reply_into') {
  const s = get(doc.peek(), p) as Node;
  const v = await pick<string>({
    kind: 'text',
    title: t('ed.chat_into_title'),
    value: (s[field] as string | undefined) ?? newId(doc.peek(), INTO_BASE[field]!),
    test: (x) => (/^[a-z][a-z0-9_]{0,31}$/.test(x) ? null : t('ed.variable_rule')),
  });
  if (!v) return;
  let d = set(doc.peek(), [...p, field], v);
  if (!s.wait) d = set(d, [...p, 'wait'], 'PT30M');
  replace(d);
}

/** A new trigger: its conversation, then its words. */
export async function settleTrigger(p: Path) {
  if (await askConv(p, 'in')) await askWords(p);
}

/** A new step: its conversation, then its text. */
export async function settleStep(p: Path) {
  if (await askConv(p, 'to')) await askMessage(p);
}
