// The Chat page (`/chat`; docs/development/ui.md, "Chat"):
// the person's conversations from the topic `chats`, Family first, then the
// others by their last message, each with its name, faces, last line, unread
// number ("99+" above 99) and a mark for mentions; a muted one quieter; a
// kind this version does not know listed by its name and not opened. "New
// conversation" asks only "With whom?" (New.tsx, loaded when it is first
// opened). The first time a person opens Chat
// they are told what the page that turns chat on says; when someone else
// set their password or turned off their second step, Chat says so, with
// who and when, until they acknowledge it. Search is above the rows
// (Search.tsx, loaded when its field is first used: until then the field
// alone, SearchDoor); not in a demo told in another language than English.
//
// The row Home (the person's notifications in Chat, HomeRow.tsx) stands
// first, before Family.
import { useEffect, useRef, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { Avatar } from '../kit/avatar';
import { Icon } from '../kit/icons';
import { Button, Card, cx, Empty, PageHead, Spinner } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { chatKey } from '../state/chat';
import { errorText } from '../state/errors';
import { demo, loadPeople, session } from '../state/system';
import { toast } from '../state/toasts';
import { relative, when } from '../text/format';
import { t } from '../text/t';
import { chat, own, type Summary } from './api';
import { KINDS } from './Conversation';
import { HomeRowLink } from './HomeRow';
import { KeptWords } from './kept';
import { nameOf, QUERY_MAX } from './names';
import { holdOverview, ordered, overview } from './store';
import { mutedAt } from './words';

/** "New conversation", loaded when it is first opened. */
const NewConversation = lazyPart(() => import('./New').then((x) => x.NewConversation));
/** Search, loaded when its field is first used. */
const SearchPart = lazyPart(() => import('./Search').then((x) => x.Search));

/**
 * Search's field before Search is loaded: the same field, which loads it when
 * first used and keeps what is typed until it is in, so that no letter is lost;
 * Search then takes it over, and the search when it was asked for.
 */
function SearchDoor({ me }: { me: string }) {
  const [q, setQ] = useState('');
  /** What is typed, also before the page is drawn again: Enter right after a letter asks with it. */
  const typed = useRef('');
  const [ask, setAsk] = useState(false);
  const [ready, setReady] = useState(false);
  const use = (asked: boolean) => {
    if (asked) setAsk(true);
    // A part that fails to load says so with Try again, in the shared helper (kit/lazy.tsx).
    void import('./Search').then(
      () => setReady(true),
      () => setReady(true),
    );
  };
  if (ready) return <SearchPart me={me} first={typed.current} ask={ask} />;
  return (
    <section class="chat-search" aria-label={t('chat.search.label')}>
      <form
        role="search"
        class="chat-search-form"
        onSubmit={(e) => {
          e.preventDefault();
          if (typed.current.trim()) use(true);
        }}
      >
        <input type="search" class="input" aria-label={t('chat.search.label')} placeholder={t('chat.search.label')} maxLength={QUERY_MAX} value={q} onFocus={() => use(false)} onInput={(e) => setQ((typed.current = (e.target as HTMLInputElement).value))} />
        <Button type="submit" disabled={!q.trim()}>
          {t('common.search')}
        </Button>
      </form>
    </section>
  );
}

/** Unread is counted up to 100 by the core, and shown up to 99, then "99+". */
export const UNREAD_SHOWN = 99;
/** Faces on a row of the list: a summary carries at most 4. */
const FACES_MAX = 4;

/** The key under which this browser remembers that the person was told what chat means. */
const toldKey = () => chatKey('told');
function wasTold(): boolean {
  try {
    return localStorage.getItem(toldKey()) === '1';
  } catch {
    return false;
  }
}
function told() {
  try {
    localStorage.setItem(toldKey(), '1');
  } catch {
    /* storage may be off: they are told again next time */
  }
}

export const unreadText = (n: number) => (n > UNREAD_SHOWN ? t('chat.unread_many', { count: UNREAD_SHOWN }) : String(n));

function Row({ s, me, now }: { s: Summary; me: string; now: number }) {
  const name = nameOf(s, me);
  const unread = s.unread ?? 0;
  const muted = mutedAt(s.muted, now);
  const opens = KINDS.has(s.kind);
  const faces = (s.faces ?? []).filter((p) => p.id !== me).slice(0, FACES_MAX);
  const who = s.last?.author ? (s.last.author.kind === 'home' ? t('chat.home') : s.last.author.id === me ? t('chat.you_short') : (s.faces?.find((p) => p.id === s.last?.author?.id)?.name ?? '')) : '';
  const inner = (
    <>
      <span class="chat-row-faces" aria-hidden="true">
        {s.kind === 'home' ? (
          <span class="avatar avatar-md chat-group-face">
            <Icon name="home" size={18} />
          </span>
        ) : faces.length ? (
          faces.map((p) => <Avatar key={p.id} id={p.id} name={p.name} colour={p.colour} picture={p.picture} size="sm" status={false} />)
        ) : (
          <span class="avatar avatar-md chat-group-face">
            <Icon name="chat" size={18} />
          </span>
        )}
      </span>
      <span class="chat-row-text">
        <span class="chat-row-name">
          {name || s.kind}
          {muted && (
            <span class="chat-row-muted" title={t('chat.muted')}>
              <Icon name="mute" size={14} />
              <span class="visually-hidden">{t('chat.muted')}</span>
            </span>
          )}
        </span>
        <span class="chat-row-last">{opens ? (s.last ? (who ? t('chat.last_by', { name: who, line: s.last.line || t('chat.last_removed') }) : s.last.line || t('chat.last_removed')) : '') : t('chat.kind_unknown')}</span>
      </span>
      <span class="chat-row-end">
        {s.last && (
          <time class="chat-row-time" dateTime={s.last.at} title={when(s.last.at)}>
            {relative(s.last.at, now)}
          </time>
        )}
        <span class="chat-row-marks">
          {!!s.mentions && (
            <span class="chat-row-mention" title={t('chat.mentions', { count: s.mentions })}>
              @<span class="visually-hidden">{t('chat.mentions', { count: s.mentions })}</span>
            </span>
          )}
          {unread > 0 && (
            <span class={cx('nav-badge num chat-row-unread', muted && 'is-muted')}>
              <span aria-hidden="true">{unreadText(unread)}</span>
              <span class="visually-hidden">{t('chat.unread', { count: unread })}</span>
            </span>
          )}
        </span>
      </span>
    </>
  );
  const cls = cx('chat-row', muted && 'is-muted', !opens && 'is-unknown');
  return <li>{opens ? <Link href={`/chat/${s.id}`} class={cls}>{inner}</Link> : <div class={cls}>{inner}</div>}</li>;
}

/** What turning chat on means, said the first time a person opens Chat. */
function FirstTime({ done }: { done: () => void }) {
  return (
    <Card class="chat-first" title={t('chat.first.title')}>
      <KeptWords />
      <Button variant="primary" onClick={done}>
        {t('chat.first.ok')}
      </Button>
    </Card>
  );
}

/** Someone else set the person's password or turned off their second step: said until acknowledged, from their chat settings as read when chat's part loaded. */
function ResetNotice({ me }: { me: string }) {
  const r = own.value?.id === me ? own.value.s.reset : undefined;
  if (!r) return null;
  const seen = async () => {
    try {
      await chat.setPersonSettings(me, { reset_seen: r.at });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <div class="banner tone-warn chat-reset" role="status">
      <Icon name="shield" />
      <p>{t(r.what === 'password' ? 'chat.reset_password' : 'chat.reset_second_step', { name: r.by_name ?? t('chat.someone'), when: when(r.at) })}</p>
      <Button size="sm" onClick={() => void seen()}>
        {t('chat.first.ok')}
      </Button>
    </div>
  );
}

/** The longest delay a timer takes (2^31 - 1 ms, about 24.8 days); a longer one would fire at once. */
const TIMER_MAX_MS = 2_147_483_647;

/** The next end of a mute among the rows after `now`, for an exact timer that draws the row again; undefined when none ends. */
export function nextMuteEnd(rows: readonly Summary[], now: number): number | undefined {
  let next: number | undefined;
  for (const s of rows) {
    const at = typeof s.muted === 'string' ? Date.parse(s.muted) : NaN;
    if (at > now && (next === undefined || at < next)) next = at;
  }
  return next;
}

export function ListPage({ now: from }: { now?: number }) {
  const me = session.value?.person.id ?? '';
  // Nobody writes in a demo: what chat means for the household is not told there.
  const [first, setFirst] = useState(() => !demo.peek() && !wasTold());
  const [starting, setStarting] = useState(false);
  // The time the rows are drawn at: moved on exactly when a mute ends, so that its row is drawn as it is.
  const [now, setNow] = useState(() => from ?? Date.now());
  useEffect(() => holdOverview(), []);
  // The faces' pictures: the people's own (state/presence.ts, pictureOf), else as chat gives them.
  useEffect(() => void loadPeople(), []);
  const all = overview.value === undefined ? undefined : ordered();
  const ends = all && nextMuteEnd(all, now);
  useEffect(() => {
    if (ends === undefined) return;
    const wait = ends - Date.now();
    // An end further than a timer reaches is come to in steps: the step moves the time on, not to the end.
    const timer = setTimeout(() => setNow(wait > TIMER_MAX_MS ? Date.now() : Math.max(ends, Date.now())), Math.min(TIMER_MAX_MS, Math.max(0, wait)));
    return () => clearTimeout(timer);
  }, [ends, now]);
  return (
    <div class="page chat-scope">
      <PageHead
        title={t('nav.chat')}
        actions={
          <Button variant="primary" icon="plus" onClick={() => setStarting(true)}>
            {t('chat.new')}
          </Button>
        }
      />
      <ResetNotice me={me} />
      {/* The core of a demo has its messages in English: in another language nothing would be found. */}
      {!demo.value?.translated() && <SearchDoor me={me} />}
      {first && (
        <FirstTime
          done={() => {
            told();
            setFirst(false);
          }}
        />
      )}
      {all === undefined ? (
        <div class="center-page" aria-busy="true">
          <Spinner label={t('common.loading')} />
        </div>
      ) : (
        <>
          <ul class="chat-rows" aria-label={t('chat.conversations')}>
            <HomeRowLink now={now} />
            {all.map((s) => (
              <Row key={s.id} s={s} me={me} now={now} />
            ))}
          </ul>
          {!all.length && <Empty icon="chat" title={t('chat.none')} />}
        </>
      )}
      {starting && <NewConversation close={() => setStarting(false)} />}
    </div>
  );
}
