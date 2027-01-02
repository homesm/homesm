// Search on the Chat page (docs/development/ui.md, "Chat"; GET /chat/search):
// the conversations the person is in, a word or the start of one, newest
// first, 50 results a page, and how far back it looked. One search runs at a
// time in the installation: one refused with `limit_reached` `chat_search`
// goes again after the `retry_after_s` the core said, by an exact timer, and a
// new search takes the place of one that waits. The results stand by their
// conversation, each with its writer, its time and the words around the
// find; a tap opens the conversation at that message, with the page around
// it (store.ts `target`, Conversation.tsx). Its writers are named as the
// answer names them (`ChatSearch.people`): one no longer here by the name
// their messages stay under. It is loaded when its field is first used:
// until then the Chat page draws the field alone (List.tsx),
// and Search takes over what was typed there, and the search asked.
import { useEffect, useRef, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { ApiError } from '../api/client';
import { Button } from '../kit/kit';
import { errorText } from '../state/errors';
import { when } from '../text/format';
import { t } from '../text/t';
import { chat, type ChatPerson, type Message, type Search as Found } from './api';
import { nameOf, QUERY_MAX } from './names';
import { overview, target } from './store';
import { valueText } from './words';

/** Writers kept for the results on the page: each answer names at most 50, and the page keeps at most RESULTS_MAX results. */
const WRITERS_MAX = 500;

export { QUERY_MAX } from './names';
/** Results kept on the page at most: ten pages of 50; beyond it "More results" is not offered. */
export const RESULTS_MAX = 500;
/** Characters shown before and after the find. */
export const AROUND = 40;

/** One fold as the core matches: lower case, accents taken off, runs of spaces as one. */
export const fold = (s: string) =>
  s
    .normalize('NFD')
    .replace(/\p{M}+/gu, '')
    .toLowerCase()
    .replace(/\s+/g, ' ');

/** A message's words as a reader sees them, for the words around a find. */
export function wordsOf(m: Message): string {
  return (m.parts ?? []).map((p) => (p.kind === 'text' ? (p.text ?? '') : p.kind === 'value' ? valueText(p) : (p.alt ?? p.url ?? ''))).join('');
}

/**
 * The words around the first place the folded query begins a word (else
 * anywhere, else the start): before, the find itself and after, each cut to
 * AROUND characters with "…" where words were left out.
 */
export function wordsAround(text: string, query: string): { before: string; found: string; after: string } {
  const q = fold(query).trim();
  // The folded text, with where each of its characters stood in the text.
  const chars = [...text];
  let folded = '';
  const from: number[] = [];
  let at = 0;
  for (const c of chars) {
    const f = fold(c);
    for (let i = 0; i < f.length; i++) from.push(at);
    folded += f;
    at += c.length;
  }
  from.push(text.length);
  let i = -1;
  if (q) {
    const word = new RegExp(`(^|[^\\p{L}\\p{N}])${q.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}`, 'u').exec(folded);
    i = word ? word.index + word[1]!.length : folded.indexOf(q);
  }
  if (i < 0) {
    const all = [...text];
    return { before: '', found: '', after: all.length > 2 * AROUND ? `${all.slice(0, 2 * AROUND).join('')}…` : text };
  }
  const start = from[i]!;
  const end = from[Math.min(i + q.length, from.length - 1)]!;
  const head = [...text.slice(0, start)];
  const tail = [...text.slice(end)];
  return {
    before: head.length > AROUND ? `…${head.slice(-AROUND).join('')}` : head.join(''),
    found: text.slice(start, end),
    after: tail.length > AROUND ? `${tail.slice(0, AROUND).join('')}…` : tail.join(''),
  };
}

/** Results by their conversation, in the order the first of each came (newest first). */
export function byConversation(results: readonly Message[]): [string, Message[]][] {
  const groups = new Map<string, Message[]>();
  for (const m of results) {
    const cv = m.conversation ?? '';
    const g = groups.get(cv);
    if (g) g.push(m);
    else groups.set(cv, [m]);
  }
  return [...groups];
}

/** `first`: what was typed in the Chat page's field before Search was loaded; `ask`: it was asked for too. */
export function Search({ me, first = '', ask: asking = false }: { me: string; first?: string; ask?: boolean }) {
  const [, go] = useLocation();
  const [q, setQ] = useState(first);
  const [asked, setAsked] = useState('');
  const [found, setFound] = useState<{ results: Message[]; more: boolean; reached?: string } | undefined>();
  const [busy, setBusy] = useState(false);
  const [waits, setWaits] = useState(false);
  const [error, setError] = useState('');
  /** The writers of the results, as the answers named them. */
  const writers = useRef(new Map<string, ChatPerson>());
  const timer = useRef<ReturnType<typeof setTimeout>>();
  /** The search the page asks for now: an answer to an older one is dropped. */
  const now = useRef(0);
  const inFlight = useRef(false);
  useEffect(() => {
    if (asking) start();
    return () => clearTimeout(timer.current);
  }, []);

  /** Asks once; another search of the installation that runs answers when to ask again. */
  const ask = async (text: string, before: { conversation: string; place: number } | undefined, n: number) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setBusy(true);
    try {
      const a: Found = await chat.search(text, before);
      if (n !== now.current) return;
      if (!before) writers.current = new Map();
      for (const p of a.people ?? []) if (writers.current.size < WRITERS_MAX || writers.current.has(p.id)) writers.current.set(p.id, p);
      setWaits(false);
      setFound((was) => {
        const results = [...(before ? (was?.results ?? []) : []), ...a.results].slice(0, RESULTS_MAX);
        return { results, more: a.more && results.length < RESULTS_MAX, ...(a.reached ? { reached: a.reached } : {}) };
      });
    } catch (e) {
      if (n !== now.current) return;
      if (e instanceof ApiError && e.code === 'limit_reached' && e.limit === 'chat_search') {
        // One search at a time in the installation: this one goes when the core said.
        setWaits(true);
        timer.current = setTimeout(() => void ask(text, before, n), Math.max(1, e.retryAfter ?? 1) * 1000);
      } else setError(errorText(e));
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
  };

  const start = (e?: Event) => {
    e?.preventDefault();
    const text = q.trim().slice(0, QUERY_MAX);
    if (!text || inFlight.current) return;
    clearTimeout(timer.current);
    const n = ++now.current;
    setAsked(text);
    setError('');
    setFound(undefined);
    void ask(text, undefined, n);
  };

  const more = () => {
    const last = found?.results.at(-1);
    if (!last?.conversation || inFlight.current) return;
    void ask(asked, { conversation: last.conversation, place: last.place }, now.current);
  };

  const writer = (m: Message, cv: string) => {
    const a = m.author;
    if (a.kind === 'home') return t('chat.home');
    if (a.id === me) return t('chat.you_short');
    const p = writers.current.get(a.id ?? '') ?? overview.value?.get(cv)?.faces?.find((x) => x.id === a.id);
    return !p ? t('chat.someone') : p.gone ? t('chat.gone_person', { name: p.name }) : p.name;
  };

  const open = (m: Message) => {
    if (!m.conversation) return;
    target.value = { cv: m.conversation, id: m.id };
    go(`/chat/${m.conversation}`);
  };

  return (
    <section class="chat-search" aria-label={t('chat.search.label')}>
      <form role="search" class="chat-search-form" onSubmit={start}>
        <input type="search" class="input" aria-label={t('chat.search.label')} placeholder={t('chat.search.label')} maxLength={QUERY_MAX} value={q} autoFocus onInput={(e) => setQ((e.target as HTMLInputElement).value)} />
        <Button type="submit" busy={busy} disabled={!q.trim()}>
          {t('common.search')}
        </Button>
      </form>
      <div role="status" class="chat-quiet">
        {waits ? t('chat.search.busy') : error}
      </div>
      {found && (
        <>
          {!found.results.length ? (
            <p class="chat-quiet">{t('chat.search.none', { q: asked })}</p>
          ) : (
            byConversation(found.results).map(([cv, list]) => (
              <section key={cv} class="chat-found" aria-label={nameOf(overview.value?.get(cv), me) || t('chat.this_conversation')}>
                <h2 class="chat-found-name">{nameOf(overview.value?.get(cv), me) || t('chat.this_conversation')}</h2>
                <ul class="chat-rows">
                  {list.map((m) => {
                    const w = wordsAround(wordsOf(m), asked);
                    return (
                      <li key={`${cv}/${m.id}`}>
                        <button type="button" class="chat-row chat-found-one" onClick={() => open(m)}>
                          <span class="chat-row-text">
                            <span class="chat-row-name">{writer(m, cv)}</span>
                            <span class="chat-found-words">
                              {w.before}
                              {w.found && <mark>{w.found}</mark>}
                              {w.after}
                            </span>
                          </span>
                          <time class="chat-row-time" dateTime={m.at}>
                            {when(m.at)}
                          </time>
                        </button>
                      </li>
                    );
                  })}
                </ul>
              </section>
            ))
          )}
          {found.reached && <p class="chat-quiet">{t('chat.search.reached', { when: when(found.reached) })}</p>}
          {found.more && (
            <div class="chat-older">
              <Button size="sm" busy={busy} onClick={more}>
                {t('chat.search.more')}
              </Button>
            </div>
          )}
        </>
      )}
    </section>
  );
}
