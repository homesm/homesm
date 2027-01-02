// What a conversation is called for its reader (docs/development/ui.md,
// "Chat"): its own name; Family in the reader's language until renamed; in a
// direct conversation the other person; a group without a name by its
// members' first names. And why a message was not sent, in words.
import { ApiError } from '../api/client';
import { errorText } from '../state/errors';
import { list } from '../text/format';
import { t, tx } from '../text/t';
import type { ChatPerson } from './api';

/** Names shown for a group without a name: a few, then the list says the rest by how many. */
const NAMES_SHOWN = 4;

export function nameOf(c: { kind: string; name?: string | null; people?: ChatPerson[]; faces?: ChatPerson[] } | undefined, me: string): string {
  if (!c) return '';
  if (c.name) return c.name;
  if (c.kind === 'home') return t('chat.family');
  const others = (c.people ?? c.faces ?? []).filter((p) => p.id !== me);
  if (!others.length) return t('chat.only_you');
  if (c.kind === 'direct') return others[0]!.name;
  const first = others.map((p) => p.name.split(/\s+/)[0] || p.name);
  if (first.length <= NAMES_SHOWN) return list(first);
  return list([...first.slice(0, NAMES_SHOWN - 1), t('chat.and_more', { count: first.length - (NAMES_SHOWN - 1) })]);
}

/** A group's name; a ready-made group that nobody renamed (its name null) by its preset, in the reader's language. None for a group without either. */
export function groupName(g: { name?: string | null; preset?: string } | undefined): string | undefined {
  if (g?.name) return g.name;
  return g?.preset ? tx(`groups.preset_${g.preset}`, g.preset) : undefined;
}

/** Why a message was not sent, in words: the queue's own reasons, chat's refusals, or the API's error text. */
export function whyText(why: string | undefined): string {
  return tx(`chat.why.${why}`, errorText(new ApiError(0, (why ?? 'internal') as never)));
}

/** A search's words at most, as the core takes them: the Chat page's field holds no more before Search is loaded. */
export const QUERY_MAX = 100;
