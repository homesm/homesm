// What chat's pages say and work out, apart from drawing (docs/development/
// ui.md, "Chat"): a message's parts made from the writing field and back,
// whose name a person has, the lines of the system's own kind in the
// reader's language, a value formatted for the reader, who has seen up to
// which message, and when a mute ends. Pure where it can be: the clock and
// the home's time zone are given, so that tests drive them.
import { clockDate, isoText, midnight, quantity, relativeDays, textLocale, timeOfDay, when } from '../text/format';
import { optionName } from '../text/names';
import { t, tx } from '../text/t';
import type { Author, ChatPerson, Conversation, Message, Part } from './api';
import { groupName } from './names';
import { present } from './sync';

/** Mentions in one message at most, as the core takes them. */
export const MENTIONS_MAX = 20;
/** Kinds of conversation this version opens; another is listed with its name and not opened. */
export const KINDS = new Set(['home', 'direct', 'group']);
/** The first line of what waits, for the bar above the field. */
export const partsLine = (parts: { text?: string; url?: string; alt?: string }[]) => parts.map((p) => p.text ?? p.url ?? p.alt ?? '').join('').split('\n')[0]?.slice(0, 100) ?? '';
/** Whether a part links one of the home's own things: drawn as a card below the words, never in them. */
export const isRef = (p: Part) => p.kind === 'ref';
/** The six reactions offered; the rest come from the keyboard. */
export const OFFERED = ['👍', '❤️', '😂', '😮', '😢', '🙏'] as const;
/** A reaction typed from the keyboard at most, as the core takes it (characters). */
export const EMOJI_MAX = 32;
/** "Seen" and writing marks are shown only in conversations of at most this many people. */
export const MARKS_MEMBERS_MAX = 20;
/** `everyone` is offered to anyone only in a conversation of at most this many people; above it, only to who runs it. */
export const EVERYONE_MEMBERS_MAX = 20;
/** The hour of "tomorrow morning", in the home's time zone. */
export const MORNING_HOUR = 7;

const HOUR = 3600_000;

// ---- who is who

/** A person of a conversation: its people as they are now, else a writer no longer here. */
export function personIn(h: Conversation | undefined, gone: ReadonlyMap<string, ChatPerson>, id: string | undefined): ChatPerson | undefined {
  if (!id) return undefined;
  return h?.people.find((p) => p.id === id) ?? gone.get(id);
}

/** A person's name, or "Someone" when the page does not know them. */
export const nameIn = (h: Conversation | undefined, gone: ReadonlyMap<string, ChatPerson>, id: string | undefined) => personIn(h, gone, id)?.name ?? t('chat.someone');

/** The writer's name: the home's is "Home". */
export function authorName(h: Conversation | undefined, gone: ReadonlyMap<string, ChatPerson>, a: Author | undefined): string {
  if (!a) return t('chat.someone');
  if (a.kind === 'home') return t('chat.home');
  return nameIn(h, gone, a.id);
}

/** Whether the person runs the conversation. */
export const runsIt = (h: Conversation | undefined, me: string) => !!h?.people.find((p) => p.id === me)?.admin;

/** Whether the home is a member. */
export const homeIn = (h: Conversation | undefined) => !!h?.members.some((m) => m.kind === 'home');

// ---- the writing field

/** A mention chosen in the writing field: the words it stands as there, and the part it is. */
export interface Chosen {
  label: string;
  part: Part;
}

const LINK = /https?:\/\/[^\s<>"]+/y;
/** What ends an address found in the text without being part of it. */
const LINK_END = /[.,;:!?)\]'"]+$/;

/**
 * The parts of a message as the writing field holds it: the mentions chosen
 * there (a name typed by hand mentions nobody), the `http` and `https`
 * addresses found in it, and words. The text is taken as written; empty
 * words make no part.
 */
export function partsOf(text: string, chosen: readonly Chosen[]): Part[] {
  const labels = [...chosen].filter((c) => c.label).sort((a, b) => b.label.length - a.label.length);
  const out: Part[] = [];
  let words = '';
  let mentions = 0;
  const flush = () => {
    if (words) out.push({ kind: 'text', text: words });
    words = '';
  };
  let i = 0;
  while (i < text.length) {
    const c = mentions < MENTIONS_MAX ? labels.find((l) => text.startsWith(l.label, i)) : undefined;
    if (c) {
      flush();
      out.push({ ...c.part });
      mentions++;
      i += c.label.length;
      continue;
    }
    // An address only where a word starts.
    if ((i === 0 || /\s/.test(text[i - 1] ?? '')) && (text.startsWith('http://', i) || text.startsWith('https://', i))) {
      LINK.lastIndex = i;
      const m = LINK.exec(text);
      const url = m?.[0].replace(LINK_END, '') ?? '';
      if (url.length > 'https://'.length) {
        flush();
        out.push({ kind: 'link', url });
        i += url.length;
        continue;
      }
    }
    words += text[i];
    i++;
  }
  flush();
  return out;
}

/** The writing field's text and mentions for a message being edited. */
export function textOf(parts: readonly Part[] | undefined, label: (p: Part) => string): { text: string; chosen: Chosen[] } {
  let text = '';
  const chosen: Chosen[] = [];
  for (const p of parts ?? []) {
    if (p.kind === 'text') text += p.text ?? '';
    else if (p.kind === 'link') text += p.url ?? '';
    else if (p.kind === 'person' || p.kind === 'group' || p.kind === 'everyone' || p.kind === 'home') {
      const l = label(p);
      text += l;
      const { alt: _alt, ...rest } = p;
      if (!chosen.some((c) => c.label === l)) chosen.push({ label: l, part: rest });
    } else if (!isRef(p)) text += p.alt ?? '';
  }
  return { text, chosen };
}

/** Whether the parts say a message to the home: they mention it. A reply to the home's message is too, which the caller knows. */
export const mentionsHome = (parts: readonly Part[]) => parts.some((p) => p.kind === 'home');

/** The `@` being typed just before the caret: what follows it, or undefined when none is. */
export function atBefore(text: string, caret: number): { from: number; query: string } | undefined {
  const before = text.slice(0, caret);
  const m = /(^|\s)@([^\s@]{0,40})$/.exec(before);
  if (!m) return undefined;
  return { from: caret - m[2]!.length - 1, query: m[2]! };
}

// ---- what a message says

/** A value of an automation, formatted for the reader through the formatting module. */
export function valueText(p: Part): string {
  const v = p.value;
  if (!v) return p.alt ?? '';
  if (v.number !== undefined) return quantity(v.number, v.unit, 1);
  if (v.duration) return isoText(v.duration, 'long');
  if (v.instant) return when(v.instant);
  if (v.time) return timeOfDay(v.time);
  if (v.option) return optionName(v.option, v.capability);
  return p.alt ?? '';
}

/** The words of a part that is not drawn as words of its own: a mention by the name as it is now. */
export function mentionText(p: Part, h: Conversation | undefined, gone: ReadonlyMap<string, ChatPerson>): string {
  if (p.kind === 'home') return `@${t('chat.home')}`;
  if (p.kind === 'everyone') return `@${t('chat.everyone')}`;
  if (p.kind === 'person') {
    const who = personIn(h, gone, p.person);
    return who ? `@${who.name}` : (p.alt ?? `@${t('chat.someone')}`);
  }
  if (p.kind === 'group') return p.alt ?? `@${t('chat.a_group')}`;
  return p.alt ?? '';
}

/** A message's words, as a reader would read them out, each thing of the home it links on a line of its own: for a reply, a pin, the live region. */
export function plainText(m: Message, h: Conversation | undefined, gone: ReadonlyMap<string, ChatPerson>): string {
  if (m.kind === 'system') return systemLine(m, h, gone);
  return (m.parts ?? [])
    .map((p) => (p.kind === 'text' ? (p.text ?? '') : p.kind === 'link' ? (p.url ?? '') : p.kind === 'value' ? valueText(p) : isRef(p) ? `\n${p.alt ?? ''}` : mentionText(p, h, gone)))
    .join('')
    .trimStart();
}

/** A line of the system's own kind (`kind: system`), in the reader's language. */
export function systemLine(m: Message, h: Conversation | undefined, gone: ReadonlyMap<string, ChatPerson>): string {
  const s = m.system;
  const person = nameIn(h, gone, s?.person);
  const by = nameIn(h, gone, s?.by);
  // A ready-made group nobody renamed has the name null: its preset names it in the reader's words.
  const group = s?.through ? (groupName(h?.members.find((x) => x.kind === 'group' && x.id === s.through)) ?? '') : '';
  switch (s?.event) {
    case 'welcome':
      return t('chat.line.welcome');
    case 'joined':
      return group ? t('chat.line.joined_through', { person, group }) : t('chat.line.joined', { person });
    case 'left':
      return group ? t('chat.line.left_through', { person, group }) : t('chat.line.left', { person });
    case 'taken_out':
      return s.by ? t('chat.line.taken_out_by', { person, by }) : t('chat.line.taken_out', { person });
    case 'earlier_shown':
      return t('chat.line.earlier_shown', { person });
    case 'renamed':
      return typeof s.value === 'string' && s.value ? t('chat.line.renamed', { by, name: s.value }) : t('chat.line.unnamed', { by });
    case 'home_hears':
      return s.value === 'everything' ? t('chat.line.hears_everything', { by }) : t('chat.line.hears_mentions', { by });
    case 'home_added':
      return t('chat.line.home_added', { by });
    case 'home_taken_out':
      return t('chat.line.home_taken_out', { by });
    case 'pass_on':
      return s.value === true ? t('chat.line.pass_on', { by }) : t('chat.line.pass_on_off', { by });
    case 'runs':
      return t('chat.line.runs', { person });
    case 'keep_shorter':
      return t('chat.line.keep_shorter');
    case 'restored':
      return t('chat.line.restored');
    default:
      // A line of a kind this version does not know.
      return tx(`chat.line.${s?.event ?? ''}`, t('chat.line.other'));
  }
}

/** What the home did with a message said to it (`handled`), or '' for a kind this version does not know. */
export function handledText(m: Message): string {
  const h = m.handled;
  if (!h) return '';
  if (h.as === 'done') return h.rule ? t('chat.handled.done_by', { rule: h.rule }) : t('chat.handled.done');
  return tx(`chat.handled.${h.as}`, '');
}

/** What a reaction reads as: its count with its name ("2 reacted with a heart"). */
export function reactionText(emoji: string, count: number): string {
  const i = OFFERED.indexOf(emoji as (typeof OFFERED)[number]);
  const name = i >= 0 ? t(`chat.emoji.${i}` as 'chat.emoji.0') : emoji;
  return t('chat.reaction', { count, name });
}

// ---- days

/** A day further back than this shows its year: a date without one is then always within the last 300 days, so it is never read as another year's. */
export const YEAR_AFTER_DAYS = 300;
/**
 * How long after the first message of a day (the day's number less an hour
 * at most) a message is in that day without asking the time zone: a day is
 * at least 23 hours long (the night the clocks move forward).
 */
const DAY_SURE = 22 * HOUR;

/**
 * The number that stands for the day of an instant in the home's time zone:
 * the same for every instant of that day, within an hour of its midnight.
 * `midnight` takes the offset of the instant it is given, which on the night
 * the clocks move is not the offset of midnight; asked again from the day's
 * middle, every instant of the day gives the same answer.
 */
export const dayOf = (at: number, tz?: string) => midnight(midnight(at, tz) + 12 * HOUR, tz);

/** When the day of `now` ends in the home's time zone: the next day's midnight, exactly, also the night the clocks move (it is within an hour of what `midnight` answers). */
export function dayEnd(now: number): number {
  const today = dayOf(now);
  const t = midnight(today + 36 * HOUR);
  return [t - HOUR, t, t + HOUR].find((c) => dayOf(c) !== today) ?? t;
}

/** For each instant of a list in its order, the day it begins (`dayOf`) when it is the first of that day, else undefined: where a line between days stands. */
export function dayStarts(ats: readonly number[], tz?: string): (number | undefined)[] {
  let day = NaN;
  let from = NaN;
  return ats.map((at) => {
    if (at >= from && at < day + DAY_SURE) return undefined;
    const d = dayOf(at, tz);
    if (d === day) return undefined;
    day = d;
    from = at;
    return d;
  });
}

/** The words of the line that begins a day (`dayOf`): Today, Yesterday, else the date in the reader's language, with its year when it is more than 300 days back. */
export function dayText(day: number, now: number): string {
  const today = dayOf(now);
  const back = day === today ? 0 : day === dayOf(today - 12 * HOUR) ? -1 : undefined;
  if (back === undefined) return clockDate(day + 12 * HOUR, 'long', today - day > YEAR_AFTER_DAYS * 24 * HOUR);
  const w = relativeDays(back);
  return w.charAt(0).toLocaleUpperCase(textLocale()) + w.slice(1);
}

/** Whether a message goes on the run of the one before it: both drawn as messages, by the same writer, written the same way (at the same wall panel, as the same person). */
export function sameWriter(a: Message | undefined, b: Message): boolean {
  const drawn = (m: Message) => m.kind !== 'system' && !m.removed && !m.hidden;
  return !!a && drawn(a) && drawn(b) && a.author.kind === b.author.kind && a.author.id === b.author.id && a.via?.panel === b.via?.panel && a.via?.as === b.via?.as;
}

// ---- read marks

/**
 * "Seen": for each message, the people whose read mark reached it and no
 * later message, so that each face stands once, under the last message they
 * read. Not the person themselves, not in a conversation of more than 20
 * people.
 */
export function seenUnder(h: Conversation | undefined, messages: readonly Message[], me: string): Map<string, string[]> {
  const out = new Map<string, string[]>();
  if (!h || present(h).length > MARKS_MEMBERS_MAX || !messages.length) return out;
  for (const r of h.read ?? []) {
    if (r.person === me) continue;
    let at: Message | undefined;
    for (const m of messages) {
      if (m.place > r.seq) break;
      if (m.kind !== 'system' && !m.removed) at = m;
    }
    if (!at) continue;
    out.set(at.id, [...(out.get(at.id) ?? []), r.person]);
  }
  return out;
}

// ---- mute

/** The next 07:00 in the home's time zone after `now`: "until tomorrow morning". */
export function tomorrowMorning(now: number, tz?: string): number {
  const today = midnight(now, tz);
  for (const day of [today, midnight(today + 36 * HOUR, tz)]) {
    // The hour of the day, corrected where the clocks move that night.
    let at = day + MORNING_HOUR * HOUR;
    at += MORNING_HOUR * HOUR - (at - midnight(at, tz));
    if (at > now) return at;
  }
  return today + 31 * HOUR;
}

/** Whether a conversation is muted at `now`, by what the core answered (`true` or an instant). */
export function mutedAt(muted: boolean | string | undefined, now: number): boolean {
  if (muted === true) return true;
  return typeof muted === 'string' && Date.parse(muted) > now;
}

/** Pinned until the end of a day chosen as a date: the pin's `until` is the date itself (`YYYY-MM-DD`), whose end in the home's time zone the core works out. */
export function pinDay(day: string): string | undefined {
  return /^\d{4}-\d{2}-\d{2}$/.test(day) ? day : undefined;
}
