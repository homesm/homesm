// "Add to a list" from a message's menu (docs/development/ui.md, "Chat"):
// a part of its own, loaded when the sheet is first
// opened. The message's words as plain text (a mention as the name, a value as
// the reader sees it, a link as its address) in a field the person can
// change; the lists they may add to, by name with their kind's icon, the one
// chosen last on this device first; each line that is not empty an item, as
// if typed on the list (`POST /lists/{id}/items` with only `text`, so what the
// list remembers of quantity and section applies), one after another. A line
// too long, or too many, is said before anything is added; a refusal is said
// in the lists' own words, and what was added stays added. Nothing is written
// into the conversation and the item keeps no link to the message.
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { request } from '../api/client';
import { Icon } from '../kit/icons';
import { Button, cx, Field } from '../kit/kit';
import { KIND_ICON } from '../lists/api';
import { chatKey } from '../state/chat';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { compare } from '../text/format';
import { t } from '../text/t';
import { addable, readLists } from './Actions';
import type { ChatPerson, Conversation, Message } from './api';
import { isRef, mentionText, valueText } from './words';

/** An item's text at most, as a list takes it (1 to 200 characters, one line). */
export const ITEM_CHARS = 200;
/** Items added at once at most: a message's words are a few lines, and each is a request of its own. */
export const ITEMS_MAX = 20;
/** How much of a line too long the sheet quotes, to find it by. */
const QUOTED = 24;

/** A message's words as plain text for a list: a mention as the name, a value as the reader sees it, a link as its address, a thing of the home it links left out. */
export function listWords(m: Message, h: Conversation | undefined, gone: ReadonlyMap<string, ChatPerson>): string {
  return (m.parts ?? []).map((p) => (p.kind === 'text' ? (p.text ?? '') : p.kind === 'link' ? (p.url ?? '') : p.kind === 'value' ? valueText(p) : isRef(p) ? '' : mentionText(p, h, gone).replace(/^@/, ''))).join('');
}

/** The items of what is in the field: each line that is not empty, trimmed; the first line too long, and whether there are too many. */
export function itemsOf(text: string): { items: string[]; long?: string; many: boolean } {
  const items = text
    .split(/\r?\n/)
    .map((x) => x.trim())
    .filter(Boolean);
  return { items, long: items.find((x) => [...x].length > ITEM_CHARS), many: items.length > ITEMS_MAX };
}

/** The list chosen last on this device, for this home and person. */
function lastChosen(): string | null {
  try {
    return localStorage.getItem(chatKey('list'));
  } catch {
    return null;
  }
}
function choose(id: string) {
  try {
    localStorage.setItem(chatKey('list'), id);
  } catch {
    /* storage may be off: the choice is not remembered */
  }
}

export function ListSheet({ m, h, gone, close }: { m: Message; h: Conversation | undefined; gone: ReadonlyMap<string, ChatPerson>; close: () => void }) {
  const [, go] = useLocation();
  const [text, setText] = useState(() => listWords(m, h, gone));
  const [chosen, setChosen] = useState(lastChosen);
  const [busy, setBusy] = useState(false);
  const [why, setWhy] = useState('');
  // The lists as they are now: one may have been added or taken away since the menu read them.
  useEffect(() => void readLists(true), []);
  const all = [...(addable.value ?? [])].sort((a, b) => compare(a.name, b.name));
  const list = all.find((l) => l.id === chosen) ?? all.find((l) => l.default) ?? all[0];
  const { items, long, many } = itemsOf(text);
  const problem = long ? t('chat.list.long', { start: [...long].slice(0, QUOTED).join(''), count: ITEM_CHARS }) : many ? t('chat.list.many', { count: ITEMS_MAX }) : '';

  const add = async (e: Event) => {
    e.preventDefault();
    if (!list || problem || !items.length || busy) return;
    setBusy(true);
    setWhy('');
    choose(list.id);
    let n = 0;
    try {
      for (const one of items) {
        await request('POST', `/lists/${encodeURIComponent(list.id)}/items`, { text: one });
        n++;
      }
      close();
      toast({ tone: 'ok', text: t('chat.list.added', { count: n, list: list.name }), actions: [{ label: t('chat.list.open'), run: () => go(`/lists/${encodeURIComponent(list.id)}`) }] });
    } catch (x) {
      // What went stays on the list; the field keeps what did not, to send again or change.
      setText(items.slice(n).join('\n'));
      setWhy(n ? `${t('chat.list.part', { count: n, list: list.name })} ${errorText(x)}` : errorText(x));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form class="stack-sm" onSubmit={(e) => void add(e)}>
      <Field label={t('chat.list.words')} hint={t('chat.list.words_hint', { count: ITEMS_MAX, chars: ITEM_CHARS })} error={problem || null}>
        {(id, by) => <textarea id={id} class="input" rows={5} value={text} aria-describedby={by} aria-invalid={problem ? true : undefined} onInput={(e) => setText(e.currentTarget.value)} />}
      </Field>
      {addable.value && !all.length && (
        <p class="muted" role="status">
          {t('chat.list.none')}
        </p>
      )}
      <div class="chips" role="radiogroup" aria-label={t('chat.list.which')}>
        {all.map((l) => (
          <button
            key={l.id}
            type="button"
            role="radio"
            aria-checked={l === list}
            class={cx('chip', l === list && 'is-on')}
            onClick={() => {
              setChosen(l.id);
              choose(l.id);
            }}
          >
            <Icon name={KIND_ICON[l.kind]} size={16} />
            {l.name}
          </button>
        ))}
      </div>
      {why && (
        <p class="attention" role="alert">
          {why}
        </p>
      )}
      <div class="form-actions">
        <Button type="submit" variant="primary" icon="plus" busy={busy} disabled={!list || !!problem || !items.length}>
          {list ? t('chat.list.add_to', { list: list.name }) : t('chat.list.add')}
        </Button>
      </div>
    </form>
  );
}
